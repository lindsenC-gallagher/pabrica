//! Settings, Data: import an exported config. Like the export, started by a click or key only.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{
    App, AppContext, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, PathPromptOptions, Render, ScrollHandle, SharedString, Styled,
    Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use pabrica_core::ActionKind;
use pabrica_transfer::{Cancel, Import, KeyChange, Preview, Transfer, TransferError, name_text};
use serde_json::json;

use super::transfer::{Transfers, letter, off_thread};

pub(super) fn open_import(window: &mut Window, cx: &mut App) {
    let form = cx.new(ImportForm::new);
    let focus = form.focus_handle(cx);
    window.open_dialog(cx, move |d, _, _| {
        d.title("Import config")
            .w(px(760.0))
            .child(form.clone())
            // Enter does nothing, as on any other question.
            .on_ok(|_, _, _| false)
    });
    window.focus(&focus, cx);
}

pub(super) struct ImportForm {
    transfer: Option<Arc<Transfer>>,
    file: Option<String>,
    /// The checked file; dropping it clears its secrets from memory.
    import: Option<Import>,
    ticked: BTreeSet<String>,
    /// The ticked lines about a stored secret going somewhere new. All are needed.
    agreed: BTreeSet<String>,
    busy: bool,
    note: Option<String>,
    cancel: Cancel,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl Drop for ImportForm {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Focusable for ImportForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ImportForm {
    fn new(cx: &mut Context<Self>) -> Self {
        let transfer = cx.try_global::<Transfers>().map(|t| t.0.clone());
        let note = match &transfer {
            None => Some("Import is not available in this run of pabrica.".to_owned()),
            Some(t) => t.off().map(str::to_owned),
        };
        Self {
            transfer: transfer.filter(|t| t.off().is_none()),
            file: None,
            import: None,
            ticked: BTreeSet::new(),
            agreed: BTreeSet::new(),
            busy: false,
            note,
            cancel: Cancel::default(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let Some(transfer) = self.transfer.clone().filter(|_| !self.busy) else {
            return;
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let shown = path.display().to_string();
            let found = off_thread(move || transfer.open_import(&path))
                .recv_async()
                .await;
            let _ = this.update(cx, |this, cx| {
                this.file = Some(shown);
                this.ticked.clear();
                this.agreed.clear();
                (this.import, this.note) = match found {
                    Ok(Ok(i)) => {
                        // Only new secrets start ticked: replacing one is always a choice.
                        this.ticked = (i.preview().secrets.iter())
                            .filter(|s| !s.exists)
                            .map(|s| s.name.clone())
                            .collect();
                        (Some(i), None)
                    }
                    Ok(Err(e)) => (None, Some(e.to_string())),
                    Err(_) => (None, Some("Could not read the file.".into())),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// A line about where a secret would go that is not ticked yet.
    fn left_to_agree(&self) -> bool {
        let sends = self.import.iter().flat_map(|i| &i.preview().sends);
        sends.into_iter().any(|s| !self.agreed.contains(s))
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.left_to_agree() {
            self.note = Some("Tick each line about where your secrets would go first.".into());
            cx.notify();
            return;
        }
        let (Some(transfer), Some(import)) = (self.transfer.clone(), self.import.take()) else {
            return;
        };
        self.busy = true;
        self.note = Some("Importing...".into());
        let (ticked, agreed) = (self.ticked.clone(), self.agreed.clone());
        let cancel = self.cancel.clone();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let rx = off_thread(move || transfer.import(import, &ticked, &agreed, &stamp, &cancel));
        cx.spawn(async move |this, cx| {
            let r = rx.recv_async().await.unwrap_or(Err(TransferError::Refused(
                "The import stopped part way. The old files are in the backups folder.".into(),
            )));
            let payload = match &r {
                Ok(d) => json!({ "ok": true, "files": d.files, "secrets": d.secrets }),
                Err(_) => json!({ "ok": false }),
            };
            cx.update(|cx| {
                crate::telemetry::track(
                    cx,
                    ActionKind::ConfigChange,
                    "config.imported",
                    None,
                    payload,
                )
            });
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.note = Some(match r {
                    Ok(d) => {
                        let mut s = format!(
                            "Imported {} files and {} secrets. The files as they were are in {}.",
                            d.files,
                            d.secrets.len(),
                            d.backup.display()
                        );
                        if d.leftovers > 0 {
                            s += &format!(
                                " Deleted {} temporary files of an import that was cut off.",
                                d.leftovers
                            );
                        }
                        s
                    }
                    Err(e) => e.to_string(),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // It writes files, so never a plain key, as in ask.rs.
        if crate::ask::alt(ev) == Some("i") {
            self.apply(cx);
            return cx.stop_propagation();
        }
        match letter(ev) {
            Some("f") => self.choose(cx),
            Some(k @ ("j" | "down" | "k" | "up")) => {
                let max = self.scroll.max_offset().y;
                let mut off = self.scroll.offset();
                off.y += if matches!(k, "j" | "down") {
                    px(-60.0)
                } else {
                    px(60.0)
                };
                off.y = off.y.clamp(-max, px(0.0));
                self.scroll.set_offset(off);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn preview(&self, p: &Preview, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme().clone();
        let head = |t: &str| {
            div()
                .pt_2()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(t.to_owned())
        };
        let mut col = v_flex().gap_1().pr_3();
        if !p.sends.is_empty() {
            col = col.child(head("Your secrets would go somewhere new").text_color(theme.warning));
            col = col.child(
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child("Tick each line you expect. If one is wrong, do not import this file."),
            );
        }
        for (i, line) in p.sends.iter().enumerate() {
            let text = line.clone();
            col = col.child(
                Checkbox::new(SharedString::from(format!("import-send-{i}")))
                    .label(line.clone())
                    .checked(self.agreed.contains(line))
                    .disabled(self.busy)
                    .on_click(cx.listener(move |f, _, _, cx| {
                        toggle(&mut f.agreed, &text);
                        cx.notify();
                    })),
            );
        }
        let key_row = |c: &KeyChange| {
            let was = c.old.as_deref().unwrap_or("not set");
            let now = c.new.as_deref().unwrap_or("not set");
            let why = c.care.map(|why| {
                let why = format!("Changes {why}");
                div().pl_3().text_color(theme.warning).child(why)
            });
            v_flex()
                .text_xs()
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .child(format!("{}: {was} -> {now}", c.key)),
                )
                .children(why)
        };
        if p.config.is_empty() && p.files.is_empty() {
            col = col.child(head("Nothing pabrica reads would change"));
        }
        let mut group = None;
        for c in &p.config {
            let this = (c.care.is_some(), c.unused);
            if group != Some(this) {
                group = Some(this);
                col = col.child(match this {
                    (true, _) => head("Look at these first").text_color(theme.warning),
                    (_, false) => head("Other settings"),
                    (_, true) => head("In the file, but this pabrica does not use them"),
                });
            }
            col = col.child(key_row(c));
        }
        for f in &p.files {
            let what = if f.new { "new" } else { "replaces yours" };
            col = col.child(head(&format!("{}  ({what})", name_text(&f.path))));
            col = f.keys.iter().fold(col, |col, c| col.child(key_row(c)));
            // One block per run of lines, so a long file stays quick to draw.
            for run in f.lines.chunk_by(|a, b| a.0 == b.0) {
                let color = if run[0].0 == '+' {
                    theme.success
                } else {
                    theme.muted_foreground
                };
                let text: Vec<_> = run.iter().map(|(c, l)| format!("{c} {l}")).collect();
                col = col.child(
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(color)
                        .child(text.join("\n")),
                );
            }
            if f.keys.is_empty() && f.lines.is_empty() {
                col = col.child(div().text_xs().child("Only its layout changes."));
            }
        }
        if !p.secrets.is_empty() {
            col = col.child(head("Secrets"));
        }
        for s in &p.secrets {
            let label = if s.exists {
                format!(
                    "{}  (replaces the one you have, which is not backed up)",
                    name_text(&s.name)
                )
            } else {
                format!("{}  (new)", name_text(&s.name))
            };
            let name = s.name.clone();
            col = col.child(
                Checkbox::new(SharedString::from(format!("import-secret-{}", s.name)))
                    .label(label)
                    .checked(self.ticked.contains(&s.name))
                    .disabled(self.busy)
                    .on_click(cx.listener(move |f, _, _, cx| {
                        toggle(&mut f.ticked, &name);
                        cx.notify();
                    })),
            );
        }
        col
    }
}

fn toggle(set: &mut BTreeSet<String>, line: &str) {
    if !set.remove(line) {
        set.insert(line.to_owned());
    }
}

impl Render for ImportForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let off = self.transfer.is_none();
        let line = |t: String, color| div().text_sm().text_color(color).child(t);
        let changes = (self.import.as_ref()).map(|i| i.preview().clone());
        let changes = changes.map(|p| self.preview(&p, cx));
        // The rest of the dialog, so its button shows in a low window too.
        let list_h = (window.viewport_size().height - px(300.0)).clamp(px(120.0), px(380.0));
        v_flex()
            .key_context(crate::ask::CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .gap_3()
            .child(line(
                "Only import a file you made. pabrica checks that the file is not damaged, but it cannot tell who made it. An import can change the commands agents run and the hosts pabrica talks to. Files you have that are not in it stay.".into(),
                muted,
            ))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("import-file")
                            .label("Choose file...")
                            .child(crate::keymap::key_hint("F"))
                            .tooltip("Choose the export to read")
                            .outline()
                            .small()
                            .disabled(off || self.busy)
                            .on_click(cx.listener(|f, _, _, cx| f.choose(cx))),
                    )
                    .child(div().flex_1().min_w(px(0.0)).child(line(
                        self.file.clone().unwrap_or("No file chosen".into()),
                        muted,
                    ))),
            )
            .children(changes.map(|c| {
                div()
                    .h(list_h)
                    .flex()
                    .flex_col()
                    .child(crate::hover_scroll::hover_scroll(
                        "import-changes",
                        &self.scroll,
                        c,
                    ))
            }))
            .children(self.note.clone().map(|n| line(n, cx.theme().foreground)))
            .child(
                h_flex().gap_3().child(
                    Button::new("import-go")
                        .label("Import")
                        .child(crate::keymap::key_hint("Alt+I"))
                        .tooltip("Back up the config, then import")
                        .primary()
                        .small()
                        .disabled(
                            off || self.busy || self.import.is_none() || self.left_to_agree(),
                        )
                        .on_click(cx.listener(|f, _, _, cx| f.apply(cx))),
                ),
            )
    }
}
