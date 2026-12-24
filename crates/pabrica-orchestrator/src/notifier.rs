//! OS toasts behind a trait so tests never show one. Owned by stream S8.

use std::sync::Mutex;

use pabrica_core::{Command, Notification, NotificationKind};

#[derive(Debug, thiserror::Error)]
#[error("could not show a notification: {0}")]
pub struct NotifyError(pub String);

/// Where the commands of a click on a toast go.
pub type Picked = Box<dyn FnOnce(Vec<Command>) + Send>;

pub trait OsNotifier: Send + Sync {
    fn show(&self, n: &Notification, picked: Picked) -> Result<(), NotifyError>;
}

/// Toasts through notify-rust.
pub struct DesktopNotifier;

/// The name Windows shows on the toasts, and lists in its notification settings.
#[cfg(windows)]
const APP_ID: &str = "pabrica";

/// Tells Windows the name, once. Without it the toasts would be from "Windows PowerShell".
#[cfg(windows)]
fn registered() -> bool {
    static DONE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let path = format!("Software\\Classes\\AppUserModelId\\{APP_ID}");
        let key = windows_registry::CURRENT_USER.create(path);
        let named = key.and_then(|k| k.set_string("DisplayName", APP_ID));
        if let Err(e) = &named {
            tracing::warn!("could not register pabrica for notifications: {e}");
        }
        named.is_ok()
    });
    *DONE
}

/// Whether the toast is up until I answer it, with its buttons. Only a reminder: the buttons of
/// others can merge or allow, which takes a look at the app first.
fn waits(n: &Notification) -> bool {
    n.kind == NotificationKind::Reminder
}

/// What a click on the toast does: button number `button`, or its text when none.
fn clicked(n: &Notification, button: Option<usize>) -> Vec<Command> {
    let opens = |c: &Command| matches!(c, Command::AppNavigate { .. });
    let command = match button {
        Some(i) => n.actions.get(i).filter(|_| waits(n)),
        None => n.actions.iter().find(|a| opens(&a.command)),
    };
    let command = command.map(|a| a.command.clone());
    let focus =
        (button.is_none() || command.as_ref().is_some_and(opens)).then_some(Command::AppFocus);
    let read = command.is_some().then(|| Command::NotificationRead {
        ids: vec![n.id.clone()],
    });
    focus.into_iter().chain(command).chain(read).collect()
}

impl OsNotifier for DesktopNotifier {
    fn show(&self, n: &Notification, picked: Picked) -> Result<(), NotifyError> {
        let mut toast = notify_rust::Notification::new();
        toast.appname("pabrica").summary(&n.title).body(&n.body);
        #[cfg(windows)]
        {
            if registered() {
                toast.app_id(APP_ID);
            }
            if waits(n) {
                // Windows keeps it on screen only when it has a button too.
                toast.urgency(notify_rust::Urgency::Critical);
                for (i, a) in n.actions.iter().enumerate() {
                    toast.action(&i.to_string(), &a.label);
                }
            }
        }
        let shown = toast.show().map_err(|e| NotifyError(e.to_string()))?;
        #[cfg(windows)]
        {
            use notify_rust::NotificationResponse as R;
            let n = n.clone();
            // Its own thread, as it waits for as long as the toast is up.
            let wait = move || {
                let _ = shown.wait_for_response(|r: &R| match r {
                    R::Default => picked(clicked(&n, None)),
                    R::Action(i) => picked(clicked(&n, i.parse().ok())),
                    _ => {}
                });
            };
            let spawned = std::thread::Builder::new().name("pabrica-toast".into());
            spawned
                .spawn(wait)
                .map_err(|e| NotifyError(e.to_string()))?;
        }
        #[cfg(not(windows))]
        let _ = (shown, picked);
        Ok(())
    }
}

/// Records what would have been shown.
#[derive(Default)]
pub struct RecordingNotifier {
    shown: Mutex<Vec<Notification>>,
    /// The button to press on each toast.
    pub press: Mutex<Option<usize>>,
}

impl RecordingNotifier {
    pub fn shown(&self) -> Vec<Notification> {
        self.shown.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl OsNotifier for RecordingNotifier {
    fn show(&self, n: &Notification, picked: Picked) -> Result<(), NotifyError> {
        let shown = self.shown.lock();
        shown.unwrap_or_else(|e| e.into_inner()).push(n.clone());
        if let Some(i) = *self.press.lock().unwrap_or_else(|e| e.into_inner()) {
            picked(clicked(n, Some(i)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{NotificationAction, NotificationId, Route};

    fn toast(kind: NotificationKind, second: Command) -> Notification {
        let open = Command::AppNavigate {
            route: Route::Board,
        };
        let action = |label: &str, command| NotificationAction {
            label: label.into(),
            command,
        };
        Notification {
            id: NotificationId::from("ntf_1"),
            kind,
            level: kind.default_level(),
            title: "t".into(),
            body: String::new(),
            target: None,
            actions: vec![action("Open", open), action("Second", second)],
            dedupe_key: "k".into(),
            created_at: chrono::Utc::now(),
            read_at: None,
            resolved_at: None,
        }
    }

    #[test]
    fn a_click_opens_the_item_and_only_a_reminder_has_buttons() {
        let methods = |c: Vec<Command>| c.iter().map(|c| c.method()).collect::<Vec<_>>();
        let open = ["app.focus", "app.navigate", "notification.read"];
        let reminder = toast(NotificationKind::Reminder, Command::ChatList);
        assert_eq!(methods(clicked(&reminder, None)), open);
        assert_eq!(methods(clicked(&reminder, Some(0))), open);
        assert_eq!(
            methods(clicked(&reminder, Some(1))),
            ["chat.list", "notification.read"],
            "the window is left as it is"
        );
        let merge = toast(
            NotificationKind::MergeReady,
            Command::BoardGet {
                filter: Default::default(),
            },
        );
        assert!(waits(&reminder) && !waits(&merge));
        assert_eq!(methods(clicked(&merge, None)), open);
        assert!(
            clicked(&merge, Some(1)).is_empty(),
            "never from outside the app"
        );
    }
}
