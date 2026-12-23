//! The S3 side of the Logs page: CloudWatch exports and CloudFront access logs kept in a bucket.
//! Browse a bucket one folder at a time (`logs.s3_list`), tick objects, and read them
//! (`logs.s3_read`, gzip unpacked) into a tab. Places are saved per environment in `devops.s3_logs`.

use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use pabrica_core::{Command, Reply, S3List, S3Listing, S3Read};
use pabrica_logs::view::bookmarks::RecentFetch;
use pabrica_logs::view::scratch;

use super::LogsPage;
use super::cloud::{muted, presets_button};
use super::logic;

/// Objects one read takes at most; the engine refuses more.
const MAX_READ: usize = 200;

pub struct S3Panel {
    /// `bucket/prefix`.
    place: Entity<InputState>,
    /// Blank lists every date; else as the CloudWatch range box.
    dates: Entity<InputState>,
    listing: Option<Result<S3Listing, String>>,
    busy: bool,
    ticked: Vec<String>,
    /// Objects of a read picked under Recent, ticked once their folder is listed.
    wanted: Vec<String>,
    error: Option<String>,
}

pub fn subscriptions(p: &S3Panel, cx: &mut Context<LogsPage>) -> Vec<Subscription> {
    let enter = |this: &mut LogsPage, ev: &InputEvent, cx: &mut Context<LogsPage>| {
        if matches!(ev, InputEvent::PressEnter { .. }) {
            this.list_s3(cx);
        }
    };
    vec![
        cx.subscribe(&p.place, move |this, _, ev, cx| enter(this, ev, cx)),
        cx.subscribe(&p.dates, move |this, _, ev, cx| enter(this, ev, cx)),
    ]
}

impl S3Panel {
    pub fn new(window: &mut Window, cx: &mut Context<LogsPage>) -> Self {
        let place =
            cx.new(|cx| InputState::new(window, cx).placeholder("bucket/prefix, Enter lists it"));
        let dates =
            cx.new(|cx| InputState::new(window, cx).placeholder("Changed in: blank, 1d, a range"));
        Self {
            place,
            dates,
            listing: None,
            busy: false,
            ticked: Vec::new(),
            wanted: Vec::new(),
            error: None,
        }
    }

    /// A new environment: what was listed belongs to the old one.
    pub fn reset(&mut self) {
        self.listing = None;
        self.ticked.clear();
        self.wanted.clear();
        self.error = None;
    }

    fn place(&self, cx: &gpui::App) -> (String, String) {
        logic::split_place(&self.place.read(cx).value())
    }
}

impl LogsPage {
    /// Lists the typed place's folder through `logs.s3_list`.
    pub fn list_s3(&mut self, cx: &mut Context<Self>) {
        let zone = self.range_zone();
        let s = &mut self.s3;
        let Some(env) = self.cloud.form.env.clone() else {
            s.error = Some("Pick an environment first.".into());
            return cx.notify();
        };
        let (bucket, prefix) = s.place(cx);
        if bucket.is_empty() {
            s.error = Some(
                "Type a bucket, and a folder in it if you like: doors-logs/cloudfront/".into(),
            );
            return cx.notify();
        }
        let now = chrono::Utc::now().timestamp();
        let (from, to) = match logic::s3_range(&s.dates.read(cx).value(), now, zone) {
            Ok(r) => r,
            Err(e) => {
                s.error = Some(e);
                return cx.notify();
            }
        };
        let q = S3List {
            env,
            bucket,
            prefix,
            from,
            to,
        };
        s.busy = true;
        s.error = None;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::LogsS3List(q)).await;
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.s3;
                s.busy = false;
                s.ticked.clear();
                let wanted = std::mem::take(&mut s.wanted);
                s.listing = Some(match got {
                    Ok(Reply::S3Listing(l)) => {
                        let here = |k: &String| l.objects.iter().any(|o| o.key == *k);
                        s.ticked = wanted.iter().filter(|k| here(k)).cloned().collect();
                        let gone = wanted.len() - s.ticked.len();
                        if gone > 0 {
                            s.error = Some(format!("{gone} of its objects are not here any more."));
                        }
                        Ok(*l)
                    }
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// A read picked under Recent: its environment, folder and objects, ready to read again.
    pub(super) fn fill_s3(&mut self, r: &RecentFetch, window: &mut Window, cx: &mut Context<Self>) {
        self.cloud_open = true;
        self.cloud.source = super::cloud::Source::S3;
        self.pick_env(r.env.clone(), window, cx);
        let dates = self.s3.dates.clone();
        dates.update(cx, |d, cx| d.set_value("", window, cx));
        self.s3.wanted = r.keys.clone();
        let (bucket, prefix) = logic::split_place(&r.group);
        self.open_s3_folder(&bucket, &prefix, window, cx);
    }

    fn open_s3_folder(
        &mut self,
        bucket: &str,
        prefix: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = format!("{bucket}/{prefix}");
        self.s3
            .place
            .update(cx, |s, cx| s.set_value(text, window, cx));
        self.list_s3(cx);
    }

    /// Reads the ticked objects, or every one listed, into a tab.
    pub(super) fn read_s3(&mut self, cx: &mut Context<Self>) {
        let s = &mut self.s3;
        let (Some(env), Some(Ok(listing))) = (self.cloud.form.env.clone(), &s.listing) else {
            s.error = Some("List a folder first.".into());
            return cx.notify();
        };
        let keys: Vec<String> = if s.ticked.is_empty() {
            listing.objects.iter().map(|o| o.key.clone()).collect()
        } else {
            s.ticked.clone()
        };
        if keys.is_empty() {
            s.error = Some("Nothing to read here: pick a folder with objects.".into());
            return cx.notify();
        }
        if keys.len() > MAX_READ {
            s.error = Some(format!(
                "{} objects: tick up to {MAX_READ}, or narrow the dates.",
                keys.len()
            ));
            return cx.notify();
        }
        let (bucket, prefix, region) = (
            listing.bucket.clone(),
            listing.prefix.clone(),
            listing.region.clone(),
        );
        let recent = RecentFetch {
            group: format!("{bucket}/{prefix}"),
            profile: (self.cloud.cfg.env(&env)).map_or(String::new(), |e| e.aws.profile.clone()),
            region: region.clone(),
            env: env.clone(),
            keys: keys.clone(),
            ..RecentFetch::default()
        };
        let q = S3Read {
            env,
            bucket: bucket.clone(),
            keys: keys.clone(),
        };
        s.busy = true;
        s.error = None;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::LogsS3Read(q)).await;
            let _ = this.update(cx, |this, cx| {
                this.s3.busy = false;
                let text = match got {
                    Ok(Reply::S3Text(t)) => *t,
                    Ok(other) => {
                        this.s3.error = Some(format!("Unexpected reply: {other:?}"));
                        return cx.notify();
                    }
                    Err(e) => {
                        this.s3.error = Some(e.message);
                        return cx.notify();
                    }
                };
                if !text.errors.is_empty() {
                    this.s3.error = Some(text.errors.join("\n"));
                }
                this.settings.read(recent);
                let _ = this.settings.save(&this.dir);
                let one = (keys.len() == 1).then(|| keys[0].clone());
                let link_key = one.clone().unwrap_or_else(|| prefix.clone());
                let title = match &one {
                    Some(k) => k.rsplit('/').next().unwrap_or(k).to_owned(),
                    None => format!("s3://{bucket}/{prefix} ({})", text.objects),
                };
                let link = logic::s3_console_url(&region, &bucket, &link_key);
                this.open_s3_text(&text.text, title, link, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn open_s3_text(&mut self, text: &str, title: String, link: String, cx: &mut Context<Self>) {
        let path = match scratch::new_output_file("pabrica-s3")
            .and_then(|(p, mut f)| std::io::Write::write_all(&mut f, text.as_bytes()).map(|_| p))
        {
            Ok(p) => p,
            Err(e) => {
                self.s3.error = Some(format!("Could not write the scratch file: {e}"));
                return cx.notify();
            }
        };
        self.links.insert(path.clone(), link);
        self.status = Some(format!("Read {title}"));
        if let Some(tab) = self.open_document(&path, None, None, cx) {
            tab.update(cx, |t, _| t.title = title);
        }
        cx.notify();
    }

    /// Saves the typed place for this environment, or forgets it when saved.
    fn toggle_place(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.cloud.form.env.clone() else {
            return;
        };
        let (bucket, prefix) = self.s3.place(cx);
        if bucket.is_empty() {
            return;
        }
        let place = format!("{bucket}/{prefix}");
        let base = env.split('/').next().unwrap_or(&env).to_owned();
        let places = self.cloud.cfg.s3_logs.entry(base.clone()).or_default();
        match places.iter().position(|p| *p == place) {
            Some(i) => {
                places.remove(i);
            }
            None => places.push(place),
        }
        let patch = serde_json::json!({ "devops": { "s3_logs": { base: places.clone() } } });
        let engine = self.engine.clone();
        cx.background_spawn(async move {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_s3(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let s = &self.s3;
        let env = self.cloud.form.env.clone().unwrap_or_default();
        let saved = self.cloud.cfg.s3_places(&env).to_vec();
        let (bucket, prefix) = s.place(cx);
        let typed = format!("{bucket}/{prefix}");
        let is_saved = saved.contains(&typed);
        let mut places = h_flex().gap_1().flex_wrap();
        for (i, p) in saved.iter().enumerate() {
            let (b, pre) = logic::split_place(p);
            places = places.child(
                Button::new(("logs-s3-place", i))
                    .label(p.clone())
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_s3_folder(&b, &pre, window, cx)
                    })),
            );
        }
        let mut list = v_flex().gap_0p5();
        match &s.listing {
            None if s.busy => list = list.child(muted("Listing…", &theme)),
            None => {
                list = list.child(muted(
                    "Type a bucket and folder, then Enter. CloudFront access logs and CloudWatch exports are gzipped; they are unpacked when read.",
                    &theme,
                ))
            }
            Some(Err(e)) => {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .whitespace_normal()
                        .child(e.clone()),
                )
            }
            Some(Ok(l)) => {
                if !l.prefix.is_empty() {
                    let (b, up) = (l.bucket.clone(), logic::parent_prefix(&l.prefix));
                    list = list.child(
                        div()
                            .id("logs-s3-up")
                            .px_1()
                            .text_sm()
                            .cursor_pointer()
                            .hover(|d| d.bg(theme.accent))
                            .child("↑ ..")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_s3_folder(&b, &up, window, cx)
                            })),
                    );
                }
                for (i, f) in l.folders.iter().enumerate() {
                    let (b, f2) = (l.bucket.clone(), f.clone());
                    let name = f.strip_prefix(&l.prefix).unwrap_or(f).to_owned();
                    list = list.child(
                        div()
                            .id(("logs-s3-folder", i))
                            .px_1()
                            .text_sm()
                            .cursor_pointer()
                            .hover(|d| d.bg(theme.accent))
                            .child(format!("▸ {name}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_s3_folder(&b, &f2, window, cx)
                            })),
                    );
                }
                if l.folders.is_empty() && l.objects.is_empty() {
                    list = list.child(muted("Nothing here in these dates.", &theme));
                }
                let zone = self.range_zone();
                for (i, o) in l.objects.iter().take(1000).enumerate() {
                    let key = o.key.clone();
                    let ticked = s.ticked.contains(&o.key);
                    let name = o.key.strip_prefix(&l.prefix).unwrap_or(&o.key).to_owned();
                    let when = o
                        .modified
                        .map(|t| zone.format(t.timestamp_millis(), "%d %b %H:%M"))
                        .unwrap_or_default();
                    list = list.child(
                        h_flex()
                            .id(("logs-s3-object", i))
                            .gap_1()
                            .px_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .when(ticked, |d| d.bg(theme.accent))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(name),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(when))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(logic::size_text(Some(o.size))),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let t = &mut this.s3.ticked;
                                match t.iter().position(|x| *x == key) {
                                    Some(i) => {
                                        t.remove(i);
                                    }
                                    None => t.push(key.clone()),
                                }
                                cx.notify();
                            })),
                    );
                }
                if l.truncated {
                    list = list.child(muted(
                        "The folder has more objects than one listing reads: narrow the prefix.",
                        &theme,
                    ));
                }
            }
        }
        let what = match (&s.listing, s.ticked.len()) {
            (Some(Ok(l)), 0) => format!("Reads the {} objects listed.", l.objects.len()),
            (_, n) if n > 0 => format!("Reads the {n} ticked objects."),
            _ => String::new(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&s.place).small()))
                    .child(
                        Button::new("logs-s3-save")
                            .label(if is_saved { "★" } else { "☆" })
                            .small()
                            .ghost()
                            .disabled(bucket.is_empty())
                            .tooltip("Save this place for the environment")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_place(cx))),
                    ),
            )
            .child(places)
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&s.dates).small()))
                    .child(presets_button("logs-s3-presets", s.dates.clone())),
            )
            .child(
                div()
                    .id("logs-s3-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(muted(&what, &theme))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("logs-s3-list-btn")
                            .label(if s.busy { "Working…" } else { "List" })
                            .child(crate::keymap::key_hint("Enter"))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.list_s3(cx))),
                    )
                    .child(
                        Button::new("logs-s3-read")
                            .label("Read")
                            .child(crate::keymap::key_hint("Ctrl+Enter"))
                            .small()
                            .primary()
                            .disabled(s.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.read_s3(cx))),
                    ),
            )
            .children(s.error.clone().map(|e| {
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .whitespace_normal()
                    .child(e)
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use pabrica_core::{EngineError, EngineHandle, ErrorCode, S3Object, S3Text};
    use pabrica_logs::view::settings::LogSettings;

    use super::*;

    /// An engine with one bucket folder of `keys`.
    fn bucket(keys: &'static [&'static str]) -> EngineHandle {
        let (handle, inbox) = EngineHandle::channel();
        std::thread::spawn(move || {
            while let Ok(env) = inbox.requests.recv() {
                let object = |k: &&str| S3Object {
                    key: (*k).into(),
                    ..S3Object::default()
                };
                let answer = match env.command {
                    Command::LogsS3List(q) => Ok(Reply::S3Listing(Box::new(S3Listing {
                        bucket: q.bucket,
                        prefix: q.prefix,
                        objects: keys.iter().map(object).collect(),
                        ..S3Listing::default()
                    }))),
                    Command::LogsS3Read(q) => Ok(Reply::S3Text(Box::new(S3Text {
                        text: "one\n".into(),
                        objects: q.keys.len() as u32,
                        ..S3Text::default()
                    }))),
                    _ => Err(EngineError::new(ErrorCode::Unsupported, "not here")),
                };
                let _ = env.reply.send(answer);
            }
        });
        handle
    }

    #[test]
    fn an_s3_read_comes_back_from_recent_with_its_objects_ticked() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let engine = bucket(&["edge/a.gz", "edge/b.gz", "edge/c.gz"]);
                let (page, cx) =
                    app.add_window_view(|window, cx| LogsPage::new(engine, window, cx));
                let settle = |cx: &mut gpui::VisualTestContext| {
                    for _ in 0..20 {
                        cx.run_until_parked();
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                };
                let dir = tempfile::tempdir().unwrap();
                settle(cx);
                page.update_in(cx, |p, window, cx| {
                    p.dir = dir.path().join("settings");
                    p.settings = LogSettings::default();
                    p.cloud.cfg.environments = vec![pabrica_config::Environment {
                        name: "dev".into(),
                        ..Default::default()
                    }];
                    p.pick_env("dev".into(), window, cx);
                    p.open_s3_folder("logs", "edge/", window, cx);
                });
                settle(cx);
                page.update(cx, |p, cx| {
                    p.s3.ticked = vec!["edge/b.gz".into(), "edge/gone.gz".into()];
                    p.read_s3(cx);
                });
                settle(cx);
                let read = page.update_in(cx, |p, window, cx| {
                    assert_eq!(p.tabs.len(), 1);
                    assert_eq!(p.settings.recent_reads.len(), 1);
                    p.s3.reset();
                    p.s3.place.update(cx, |s, cx| s.set_value("", window, cx));
                    p.settings.recent_reads[0].clone()
                });
                page.update_in(cx, |p, window, cx| p.fill_s3(&read, window, cx));
                settle(cx);
                page.read_with(cx, |p, cx| {
                    assert_eq!(p.s3.place(cx), ("logs".into(), "edge/".into()));
                    assert_eq!(p.s3.ticked, ["edge/b.gz"]);
                    let said = p.s3.error.clone().unwrap_or_default();
                    assert!(said.starts_with("1 of its objects"), "{said}");
                });
            });
        run.unwrap().join().unwrap();
    }
}
