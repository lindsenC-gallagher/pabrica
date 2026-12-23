//! A bar under the top bar when the database or config was damaged at start, offering to put the
//! newest good backup back.

use gpui::{
    Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, WindowExt as _, h_flex};
use pabrica_core::{Command, EngineHandle, Reply, RestoreOffer};

pub struct RestoreBanner {
    engine: EngineHandle,
    offer: Option<RestoreOffer>,
    /// What the restore did, shown in place of the buttons.
    note: Option<String>,
    hidden: bool,
}

impl RestoreBanner {
    pub fn new(engine: EngineHandle, cx: &mut Context<Self>) -> Self {
        let e = engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::RestoreOffer(Some(offer))) = e.call(Command::BackupOffer).await {
                let _ = this.update(cx, |s, cx| {
                    s.offer = Some(offer);
                    cx.notify();
                });
            }
        })
        .detach();
        Self {
            engine,
            offer: None,
            note: None,
            hidden: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn offer(&mut self, offer: RestoreOffer, cx: &mut Context<Self>) {
        self.offer = Some(offer);
        cx.notify();
    }

    /// Hides the bar. False when it does not show.
    pub fn hide(&mut self, cx: &mut Context<Self>) -> bool {
        cx.notify();
        self.offer.is_some() && !std::mem::replace(&mut self.hidden, true)
    }

    /// A database copy waits for a restart.
    fn can_restart(&self) -> bool {
        let staged = self.offer.as_ref().is_some_and(|o| !o.config_only);
        staged && self.note.as_ref().is_some_and(|n| n.ends_with("now."))
    }

    /// The key for the button the bar shows: Restore, then Restart now.
    pub fn press(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let done = self.offer.as_ref().is_none_or(|o| o.restored);
        if self.hidden || done {
            return;
        }
        match self.note {
            None => self.ask(window, cx),
            Some(_) if self.can_restart() => restart(cx),
            Some(_) => {}
        }
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(offer) = self.offer.clone() else {
            return;
        };
        let Some(name) = offer.backup.filter(|_| !window.has_active_dialog(cx)) else {
            return;
        };
        let what = if offer.config_only {
            "config"
        } else {
            "database"
        };
        let me = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let me = me.clone();
            let alert = alert
                .title(format!("Restore the {name} copy?"))
                .description(format!("It replaces the {what} you have now."));
            crate::ask::one_act(alert, "Restore", 'r', "Cancel", move |_, cx| {
                let _ = me.update(cx, |s, cx| s.restore(cx));
            })
        });
    }

    fn restore(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.offer.clone() else {
            return;
        };
        let Some(name) = offer.backup.clone() else {
            return;
        };
        self.note = Some("Working...".into());
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let cmd = Command::BackupRestore {
                name,
                config_only: offer.config_only,
            };
            let r = engine.call(cmd).await.map(|_| ()).map_err(|e| e.message);
            let _ = this.update(cx, |s, cx| {
                s.note = Some(after_restore(&offer, r));
                cx.notify();
            });
        })
        .detach();
    }
}

/// Starts a fresh pabrica that waits for this one to exit, then quits this one.
fn restart(cx: &mut gpui::App) {
    crate::unsaved::leave(cx, restart_now);
}

fn restart_now(cx: &mut gpui::App) {
    let started = std::env::current_exe().and_then(|exe| {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--restarted");
        if pabrica_config::profile().is_demo() {
            cmd.arg("--demo");
        }
        cmd.spawn()
    });
    match started {
        Ok(_) => cx.quit(),
        Err(e) => {
            crate::recovery::keep_again(cx);
            eprintln!("pabrica: could not restart: {e}");
        }
    }
}

fn restore_label(backup: &str) -> String {
    format!("Restore {backup} copy")
}

/// What to tell me once the restore was asked for.
fn after_restore(offer: &RestoreOffer, result: Result<(), String>) -> String {
    let name = offer.backup.as_deref().unwrap_or_default();
    match result {
        Err(e) => e,
        Ok(()) if offer.config_only => format!("Put back the config from {name}."),
        Ok(()) => {
            format!("{name} goes back when pabrica next starts. Restart pabrica to do it now.")
        }
    }
}

impl Render for RestoreBanner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(offer) = self.offer.as_ref().filter(|_| !self.hidden) else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let keys = crate::keymap::ActiveKeys::get(cx)
            .label(&crate::keymap::RestoreBackup)
            .unwrap_or_default();
        let keep = Button::new("restore-offer-keep")
            .label(if self.note.is_some() || offer.restored {
                "Close"
            } else {
                "Keep going"
            })
            .ghost()
            .xsmall()
            .child(crate::keymap::key_hint(&crate::toast::hide_keys(cx)))
            .on_click(cx.listener(|s, _, _, cx| {
                s.hide(cx);
            }));
        let restart_now = Button::new("restore-offer-restart")
            .label("Restart now")
            .child(crate::keymap::key_hint(&keys))
            .primary()
            .xsmall()
            .on_click(|_, _, cx| restart(cx));
        let staged = self.can_restart();
        let action = match (&self.note, &offer.backup) {
            _ if offer.restored => div(),
            (Some(note), _) => h_flex()
                .gap_2()
                .child(SharedString::from(note.clone()))
                .when(staged, |d| d.child(restart_now)),
            (None, Some(b)) => div().child(
                Button::new("restore-offer-restore")
                    .label(restore_label(b))
                    .child(crate::keymap::key_hint(&keys))
                    .danger()
                    .xsmall()
                    .on_click(cx.listener(|s, _, window, cx| s.ask(window, cx))),
            ),
            (None, None) => div().child("There is no good backup to put back."),
        };
        h_flex()
            .w_full()
            .px_3()
            .py_0p5()
            .gap_2()
            .bg(theme.danger.opacity(0.15))
            .border_b_1()
            .border_color(theme.danger)
            .text_sm()
            .text_color(theme.foreground)
            .child(
                div()
                    .flex_1()
                    .child(SharedString::from(offer.problem.clone())),
            )
            .child(action)
            .child(keep)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(config_only: bool) -> RestoreOffer {
        RestoreOffer {
            problem: "The database fails its integrity check: page 3".into(),
            backup: Some("2026-12-20".into()),
            config_only,
            restored: false,
        }
    }

    #[test]
    fn the_button_names_the_copy_and_the_note_says_what_happens_next() {
        assert_eq!(restore_label("2026-12-20"), "Restore 2026-12-20 copy");
        assert_eq!(
            after_restore(&offer(false), Ok(())),
            "2026-12-20 goes back when pabrica next starts. Restart pabrica to do it now."
        );
        assert_eq!(
            after_restore(&offer(true), Ok(())),
            "Put back the config from 2026-12-20."
        );
        assert_eq!(after_restore(&offer(true), Err("gone".into())), "gone");
    }
}
