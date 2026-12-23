//! Settings, Data: export the config to a file.
//!
//! Started by a click or a key press only. It has no gpui action, because `app.action` and the
//! `PABRICA_UI_DEMO` steps can run any action by name.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    App, AppContext, Context, FocusHandle, Focusable, Global, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use pabrica_core::ActionKind;
use pabrica_transfer::{Cancel, Transfer, TransferError};
use serde_json::json;

use super::SettingsPage;

/// The window's export and import. Missing in `--fake` and most tests.
#[derive(Clone)]
pub struct Transfers(pub Arc<Transfer>);

impl Global for Transfers {}

impl SettingsPage {
    pub(super) fn transfer_card(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1()
            .child(self.section_title("Export", cx))
            .child(div().text_sm().text_color(muted).pb_2().child(
                "One file with config.yaml, themes, dashboards, REST files and timesheet rules.",
            ))
            .child(
                h_flex().gap_3().child(
                    Button::new("config-export")
                        .label("Export config...")
                        .tooltip("Export the config to a file  (e)")
                        .outline()
                        .small()
                        .on_click(|_, window, cx| open_export(window, cx)),
                ),
            )
    }
}

/// `f` on a thread of its own, since it reads files and may wait for a person.
fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> flume::Receiver<T> {
    let (tx, rx) = flume::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx
}

/// A plain letter key, not held down and with no modifier.
fn letter(ev: &KeyDownEvent) -> Option<&str> {
    let m = &ev.keystroke.modifiers;
    (!ev.is_held && !m.control && !m.alt && !m.platform).then_some(ev.keystroke.key.as_str())
}

pub(super) fn open_export(window: &mut Window, cx: &mut App) {
    let form = cx.new(ExportForm::new);
    let focus = form.focus_handle(cx);
    window.open_dialog(cx, move |d, _, _| {
        d.title("Export config").w(px(620.0)).child(form.clone())
    });
    window.focus(&focus, cx);
}

pub(crate) struct ExportForm {
    transfer: Option<Arc<Transfer>>,
    target: Option<PathBuf>,
    warnings: Vec<String>,
    busy: bool,
    done: bool,
    note: Option<String>,
    cancel: Cancel,
    focus: FocusHandle,
}

impl Drop for ExportForm {
    /// The dialog or window closed: an export still running writes nothing.
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Focusable for ExportForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ExportForm {
    fn new(cx: &mut Context<Self>) -> Self {
        let transfer = cx.try_global::<Transfers>().map(|t| t.0.clone());
        let note = match &transfer {
            None => Some("Export is not available in this run of pabrica.".to_owned()),
            Some(t) => t.off().map(str::to_owned),
        };
        Self {
            transfer: transfer.filter(|t| t.off().is_none()),
            target: None,
            warnings: Vec::new(),
            busy: false,
            done: false,
            note,
            cancel: Cancel::default(),
            focus: cx.focus_handle(),
        }
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let Some(transfer) = self.transfer.clone().filter(|_| !self.busy) else {
            return;
        };
        let start = pabrica_config::Env::home_dir(&pabrica_config::SystemEnv).unwrap_or_default();
        let name = format!(
            "pabrica-{}.pabrica",
            chrono::Local::now().format("%Y-%m-%d")
        );
        let rx = cx.prompt_for_new_path(&start, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.warnings = transfer.place_warnings(&path);
                this.target = Some(path);
                this.done = false;
                this.note = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let (Some(transfer), Some(target)) = (self.transfer.clone(), self.target.clone()) else {
            return;
        };
        if self.busy || self.done {
            return;
        }
        self.busy = true;
        self.note = Some("Exporting...".into());
        let cancel = self.cancel.clone();
        let shown = target.display().to_string();
        let rx = off_thread(move || transfer.export(&target, &cancel));
        cx.spawn(async move |this, cx| {
            let r = rx.recv_async().await.unwrap_or(Err(TransferError::Refused(
                "The export stopped. Nothing was written.".into(),
            )));
            cx.update(|cx| log_export(&r, cx));
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.done = r.is_ok();
                this.note = Some(match r {
                    Ok(e) if e.links.is_empty() => format!("Exported {} files to {shown}", e.files),
                    Ok(e) => format!(
                        "Exported {} files to {shown}. Left out, because they are links: {}",
                        e.files,
                        e.links.join(", ")
                    ),
                    Err(e) => e.to_string(),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match letter(ev) {
            Some("f") => self.choose(cx),
            Some("e") => self.export(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// That an export happened, never where to.
fn log_export(r: &Result<pabrica_transfer::Exported, TransferError>, cx: &App) {
    let payload = match r {
        Ok(e) => json!({ "ok": true, "files": e.files }),
        Err(_) => json!({ "ok": false }),
    };
    crate::telemetry::track(
        cx,
        ActionKind::ConfigChange,
        "config.exported",
        None,
        payload,
    );
}

impl Render for ExportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (muted, warning) = (cx.theme().muted_foreground, cx.theme().warning);
        let off = self.transfer.is_none();
        let line = |t: String, color| div().text_sm().text_color(color).child(t);
        v_flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .gap_3()
            .child(line(
                "Holds config.yaml, themes, dashboards, REST files and timesheet rules. A password you typed straight into one of those files goes with it. Only your account on this PC can read the file.".into(),
                muted,
            ))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("export-file")
                            .label("Choose file...")
                            .tooltip("Choose where to save  (f)")
                            .outline()
                            .small()
                            .disabled(off || self.busy)
                            .on_click(cx.listener(|f, _, _, cx| f.choose(cx))),
                    )
                    .child(div().flex_1().min_w(px(0.0)).child(line(
                        self.target
                            .as_ref()
                            .map_or("No file chosen".into(), |t| t.display().to_string()),
                        muted,
                    ))),
            )
            .children(self.warnings.iter().map(|w| line(w.clone(), warning)))
            .children(self.note.clone().map(|n| line(n, cx.theme().foreground)))
            .child(
                h_flex().gap_3().child(
                    Button::new("export-go")
                        .label("Export")
                        .tooltip("Write the file  (e)")
                        .primary()
                        .small()
                        .disabled(off || self.busy || self.done || self.target.is_none())
                        .on_click(cx.listener(|f, _, _, cx| f.export(cx))),
                ),
            )
    }
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
