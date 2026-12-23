//! Make secret: moves a value from the environments file or a `.http` file to the keystore. The
//! keystore has it, and says so, before a file changes, so it is never in neither place.

use gpui::{App, Context, Window};
use gpui_base::input::{Diagnostic, DiagnosticSeverity};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::RopeExt as _;
use gpui_component::{WindowExt as _, h_flex};
use pabrica_core::{Command, Reply, SecretKey};
use pabrica_http::{MIN_HIDDEN, Warning, WarningKind};

use super::*;

/// A value on its way to the keystore. No `Debug`, so it cannot end up in a log line.
#[derive(Clone)]
pub(super) struct Moving {
    /// The file that holds the value now.
    file: String,
    env: String,
    name: String,
    value: String,
    key: String,
}

impl RestPage {
    /// Alt+M: moves the value under the cursor to the keystore, or goes to the first one marked.
    pub(super) fn make_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.note = self.start_moving(window, cx).err();
        cx.notify();
    }

    fn start_moving(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.moving {
            return Err("Still moving the last value to the keystore.".into());
        }
        self.follow_disk(window, cx);
        let Some(open) = &self.open else {
            return Err("Open a file first.".into());
        };
        let (file, text, at) = {
            let e = open.editor.read(cx);
            (open.name.clone(), e.value().to_string(), e.cursor())
        };
        let envs = std::fs::read_to_string(self.dir.join(ENV_FILE)).unwrap_or_default();
        let envs = if file == ENV_FILE { &text } else { &envs };
        let envs = pabrica_http::parse_env(envs)
            .map_err(|e| format!("Fix the environments file first. {e}"))?;
        if file != ENV_FILE {
            let Some((name, value, _)) = pabrica_http::variable_at(&text, at) else {
                return Err(self.go_to_marked(&text, at, window, cx));
            };
            let env = self
                .env
                .clone()
                .ok_or("Pick the environment this secret is for first.")?;
            let vars = envs.0.get(&env);
            if vars.is_none_or(|v| v.contains_key(&name)) {
                return Err(format!(
                    "{env} is missing or already has a {name}, so nothing changed. Rename one first."
                ));
            }
            let key = pabrica_http::keystore_name(&envs, &env, &name);
            return self.check_free(
                Moving {
                    file,
                    env,
                    name,
                    value,
                    key,
                },
                window,
                cx,
            );
        }
        let spans = pabrica_http::env_spans(&text);
        let line = |i: usize| text[..i].matches('\n').count();
        let here = spans
            .iter()
            .find(|s| s.range.start <= at && at <= s.range.end)
            .or_else(|| {
                let mut on = spans.iter().filter(|s| line(s.range.start) == line(at));
                on.next().filter(|_| on.next().is_none())
            });
        let Some(s) = here else {
            return Err(self.go_to_marked(&text, at, window, cx));
        };
        let key = pabrica_http::keystore_name(&envs, &s.env, &s.name);
        if let Some(old) = &s.keystore {
            let Some(other) = pabrica_http::sharer(&spans, &s.env, old) else {
                return Err(format!("{} is already in the keystore, as {old}.", s.name));
            };
            // Only the name changes: the page cannot read the old value to copy it.
            let saved = self.edit_file(
                ENV_FILE,
                |t| {
                    pabrica_http::point_at_keystore(t, &s.env, &s.name, &key, |x| {
                        x.keystore.as_ref() == Some(old)
                    })
                },
                window,
                cx,
            )?;
            self.reload(window, cx);
            if !saved {
                return Err(format!(
                    "{} now names {key}, but Environments is not saved. {} saves it.",
                    s.env,
                    crate::keymap::display_keys(SAVE_KEYS)
                ));
            }
            return Err(format!(
                "{} no longer shares {old} with {other}. Its own secret is {key}: pick {} and set it in the Keystore row.",
                s.env, s.env
            ));
        }
        let m = Moving {
            file,
            env: s.env.clone(),
            name: s.name.clone(),
            value: s.text.clone().unwrap_or_default(),
            key,
        };
        self.check_free(m, window, cx)
    }

    /// With no value to move under the cursor: the mark on its line, else the first one.
    fn go_to_marked(
        &mut self,
        text: &str,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let line = |i: usize| text[..i].matches('\n').count();
        let mut marks = self.warnings.iter();
        let here = marks.find(|w| line(w.range.start) == line(at));
        let Some(w) = here.or(self.warnings.first()) else {
            return "Put the cursor on a value to move it to the keystore.".into();
        };
        let line = line(w.range.start);
        let note = format!("{} {}", w.message, self.fix(w));
        self.jump_to(line, window, cx);
        self.focus_editor(window, cx);
        note
    }

    /// What to do about a warning.
    fn fix(&self, w: &Warning) -> String {
        let key = crate::keymap::display_keys(MAKE_SECRET_KEYS);
        match w.kind {
            WarningKind::Movable => format!("{key} moves it to the keystore."),
            WarningKind::Inline => {
                format!("Put it in a line of its own, @name = value, then press {key} there.")
            }
            WarningKind::Shared => format!("{key} gives this one a secret of its own."),
        }
    }

    /// Never writes over a secret that is there without asking.
    fn check_free(
        &mut self,
        m: Moving,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if m.value.is_empty() {
            return Err(format!("{} has no value to move.", m.name));
        }
        if !pabrica_http::placeholders(&m.value).is_empty() {
            return Err(format!(
                "{} uses another variable, and a keystore secret is sent as it is. Move only the secret part.",
                m.name
            ));
        }
        self.moving = true;
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let set = is_set(&engine, &m.key).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.moving = false;
                match set {
                    Some(false) => this.store(m, window, cx),
                    Some(true) => this.ask_replace(m, window, cx),
                    None => {
                        this.note = Some(format!(
                            "The keystore did not say whether {} is free, so nothing changed.",
                            m.key
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    fn ask_replace(&mut self, m: Moving, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, m) = (this.clone(), m.clone());
            let alert = alert
                .title(format!("Replace the secret of {} in {}?", m.name, m.env))
                .description(format!("The keystore already has a value under {}, the entry for {} in {}. No other variable in Environments uses it. Replacing it cannot be undone.", m.key, m.name, m.env));
            crate::ask::one_act(alert, "Replace", 'r', "Cancel", move |window, cx| {
                let _ = this.update(cx, |p, cx| p.store(m.clone(), window, cx));
            })
        });
    }

    /// The keystore first, then a check that it has it, then the files.
    fn store(&mut self, m: Moving, window: &mut Window, cx: &mut Context<Self>) {
        self.moving = true;
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let key = SecretKey(m.key.clone());
            let set = Command::SecretSet {
                key,
                value: m.value.clone(),
            };
            let stored = match engine.call(set).await {
                Err(e) => Err(e.message),
                Ok(_) if is_set(&engine, &m.key).await == Some(true) => Ok(()),
                Ok(_) => Err("it is not there after storing it".into()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.moving = false;
                let note = match stored {
                    Err(e) => format!(
                        "Could not store {}: {e}. The file is as it was, with the value in it.",
                        m.key
                    ),
                    Ok(()) => {
                        let cleared = clear_copy(&m.value, cx);
                        let done = this.finish_moving(&m, window, cx);
                        format!("{done}{}{cleared}", short_note(&m.value))
                    }
                };
                this.reload(window, cx);
                this.note = Some(note);
                cx.notify();
            });
        })
        .detach();
    }

    /// Takes the value out of the files. Returns what to tell the user.
    fn finish_moving(&mut self, m: &Moving, window: &mut Window, cx: &mut Context<Self>) -> String {
        let only = disk::only_name(&self.dir.join(&m.file));
        let named = if m.file == ENV_FILE {
            self.edit_file(
                ENV_FILE,
                |t| {
                    pabrica_http::point_at_keystore(t, &m.env, &m.name, &m.key, |s| {
                        s.text.as_ref() == Some(&m.value)
                    })
                },
                window,
                cx,
            )
        } else {
            self.edit_file(
                ENV_FILE,
                |t| pabrica_http::add_secret(t, &m.env, &m.name, &m.key),
                window,
                cx,
            )
            .and_then(|_| {
                self.edit_file(
                    &m.file,
                    |t| pabrica_http::drop_variable(t, &m.name, &m.value),
                    window,
                    cx,
                )
            })
        };
        let saved = match named {
            Ok(saved) => saved,
            Err(e) => {
                return format!(
                    "The keystore has the value as {}, but it is still in a file too. {e}",
                    m.key
                );
            }
        };
        if !saved {
            let reads = if m.file == ENV_FILE {
                ", and a send reads that"
            } else {
                ""
            };
            return format!(
                "The keystore has {} as {}, but {} is not saved: on disk it still has its old text{reads}. {} saves it.",
                m.name,
                m.key,
                m.file,
                crate::keymap::display_keys(SAVE_KEYS)
            );
        }
        if !only {
            return format!(
                "The keystore has {} as {}, and {} no longer has the value. But that file has another name on disk (a hard link), or pabrica could not tell, and the old value is still under that name. Delete it there, or change the secret where it was issued.",
                m.name, m.key, m.file
            );
        }
        let mut note = format!(
            "Moved {} to the keystore as {}. If this file was ever shared, committed or backed up, the old value is still in that copy: change it where it was issued. Undo starts afresh here, so it cannot bring the value back.",
            m.name, m.key
        );
        if m.file != ENV_FILE {
            let without = self.envs_without(&m.name);
            if !without.is_empty() {
                note.push_str(&format!(
                    " {} was for every environment before. It is not in {} now, so a send there fails until you add it.",
                    m.name,
                    without.join(", ")
                ));
            }
        }
        note
    }

    fn envs_without(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join(ENV_FILE)).unwrap_or_default();
        let envs = pabrica_http::parse_env(&text).unwrap_or_default();
        let mut names = envs.names();
        names.retain(|e| envs.vars(e).is_some_and(|v| !v.contains_key(name)));
        names.into_iter().map(str::to_owned).collect()
    }

    /// Makes one change to a file on disk and to its unsaved text, leaving other unsaved edits
    /// unsaved. Whether the file on disk has the change; an error when neither text could take it.
    fn edit_file(
        &mut self,
        name: &str,
        edit: impl Fn(&str) -> Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        let path = self.dir.join(name);
        let on_disk = std::fs::read_to_string(&path).ok();
        let disk = on_disk.as_deref().and_then(&edit);
        if let Some(t) = &disk {
            let same = || std::fs::read_to_string(&path).ok() == on_disk;
            let wrote = pabrica_config::try_write_atomic_if(&path, t, same)
                .map_err(|e| format!("Could not save {name}: {e}."))?;
            if !wrote {
                return Err(format!(
                    "{name} changed meanwhile, so it was left as it is."
                ));
            }
        }
        let mut shown = false;
        if let Some(d) = self.drafts.get_mut(name) {
            if disk.is_some() && d.saved == on_disk {
                d.saved = disk.clone();
            }
            d.replaced.clear();
            if let Some(t) = edit(&d.text) {
                d.text = t;
                shown = true;
            }
        }
        if let Some(o) = self.open.as_mut().filter(|o| o.name == name) {
            // Someone else's change stays one, so the next save still asks about it.
            if disk.is_some() && o.saved == on_disk {
                o.saved = disk.clone();
            }
            // They may hold the value, and undo starts afresh below.
            o.replaced.clear();
            let editor = o.editor.clone();
            let text = editor.read(cx).value().to_string();
            if let Some(t) = edit(&text) {
                // It has the text from before the last edit, which may hold the value too.
                o.endings.hold(cx);
                editor.update(cx, |e, cx| {
                    let at = e.cursor_position();
                    e.set_value(t, window, cx);
                    // Read only for a moment: that empties the undo history, which holds the value.
                    let was = !e.is_editable();
                    e.set_readonly(false, cx);
                    e.set_readonly(true, cx);
                    e.set_readonly(was, cx);
                    e.set_cursor_position(at, window, cx);
                });
                shown = true;
            }
            // Vim's own undo, register and repeat may hold it as well.
            if let Some(v) = &mut self.vim {
                *v = Vim::default();
            }
            self.parse(cx);
        }
        if disk.is_none() && !shown {
            return Err(format!(
                "{name} changed meanwhile, so it was left as it is."
            ));
        }
        Ok(disk.is_some())
    }

    /// Marks secrets in plain text, and shared ones, in the open editor.
    pub(super) fn mark_secrets(&mut self, text: &str, cx: &mut App) {
        let Some(open) = &self.open else {
            self.warnings.clear();
            return;
        };
        self.warnings = if open.name == ENV_FILE {
            pabrica_http::env_warnings(text)
        } else {
            pabrica_http::http_warnings(text)
        };
        let marks: Vec<_> = self
            .warnings
            .iter()
            .map(|w| (w.range.clone(), format!("{} {}", w.message, self.fix(w))))
            .collect();
        open.editor.update(cx, |e, cx| {
            let rope = e.text().clone();
            let Some(set) = e.diagnostics_mut() else {
                return;
            };
            set.reset(&rope);
            set.extend(marks.into_iter().map(|(r, message)| {
                let range = rope.offset_to_position(r.start)..rope.offset_to_position(r.end);
                Diagnostic::new(range, message).with_severity(DiagnosticSeverity::Warning)
            }));
            cx.notify();
        });
    }

    /// How many are marked, with the button that moves them.
    pub(super) fn warnings_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let first = self.warnings.first()?;
        let more = match self.warnings.len() - 1 {
            0 => String::new(),
            n => format!(" And {n} more."),
        };
        let theme = cx.theme();
        Some(
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .text_xs()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.warning)
                        .child(format!("{}{more}", first.message)),
                )
                .child(
                    Button::new("rest-make-secret")
                        .label("Make secret")
                        .xsmall()
                        .ghost()
                        .tooltip("Moves the value under the cursor to the keystore, or goes to the first one marked")
                        .child(hint(MAKE_SECRET_KEYS))
                        .on_click(cx.listener(|this, _, window, cx| this.make_secret(window, cx))),
                ),
        )
    }
}

/// The warning for a stored secret that `Hider` leaves alone, which trims it first too.
pub(super) fn short_note(value: &str) -> String {
    if value.trim().chars().count() >= MIN_HIDDEN {
        return String::new();
    }
    format!(
        " It has under {MIN_HIDDEN} characters, so it is not hidden when a server sends it back in a response."
    )
}

/// Empties the clipboard when it holds `value` and nothing else. Returns what to say about it.
fn clear_copy(value: &str, cx: &mut App) -> &'static str {
    let held = cx.read_from_clipboard().and_then(|c| c.text());
    if held.as_deref() != Some(value) {
        return "";
    }
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
    " The clipboard held it too and is empty now. Clipboard history (Win+V) may still have it."
}

/// `None` when the keystore gave no clear answer.
async fn is_set(engine: &EngineHandle, key: &str) -> Option<bool> {
    let keys = vec![SecretKey(key.to_owned())];
    match engine.call(Command::SecretStatus { keys }).await {
        Ok(Reply::Secrets(s)) => s.iter().find(|s| s.key.0 == key).map(|s| s.set),
        _ => None,
    }
}
