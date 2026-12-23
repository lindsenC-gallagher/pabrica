//! A file a page wants to save. The page never picks the place: I do, or nothing is written.
//! pabrica does not open or run the file.

use std::path::{Path, PathBuf};

use gpui::{Context, Window};
use gpui_component::WindowExt as _;
use gpui_component::notification::Notification;

use super::pane::WebPane;

type Answer = Box<dyn FnOnce(Option<&Path>)>;

/// The browser waits for the answer. Dropped without one, the download is cancelled.
pub struct Download {
    /// Where the browser would have saved it.
    wanted: PathBuf,
    answer: Option<Answer>,
}

impl Download {
    pub fn new(wanted: PathBuf, answer: impl FnOnce(Option<&Path>) + 'static) -> Self {
        Self {
            wanted,
            answer: Some(Box::new(answer)),
        }
    }

    fn save_to(mut self, path: &Path) {
        if let Some(answer) = self.answer.take() {
            answer(Some(path));
        }
    }

    fn name(&self) -> String {
        let name = self.wanted.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            answer(None);
        }
    }
}

/// How a download ended.
pub enum Done {
    Saved(PathBuf),
    Failed(PathBuf),
    /// The place to save it cannot be asked for here.
    Refused,
}

/// One message at a time, however many files a page sends.
struct Said;

fn say(text: String, window: &mut Window, cx: &mut Context<WebPane>) {
    window.push_notification(Notification::info(text).id::<Said>(), cx);
}

impl WebPane {
    pub(super) fn download(&mut self, d: Download, window: &mut Window, cx: &mut Context<Self>) {
        let site = super::host_of(self.url()).unwrap_or_else(|| "The page".into());
        let name = d.name();
        // A page out of sight, or one that sends many, cannot fill the screen with questions.
        if !self.visible() {
            let why = "Open its tab and download it again.";
            return say(
                format!("{site} may not save {name:?} now. {why}"),
                window,
                cx,
            );
        }
        if self.asking.replace(true) {
            return;
        }
        // Windows can hide the end of a name, such as .exe, in its own dialog.
        say(format!("{site} wants to save {name:?}."), window, cx);
        let folder = d.wanted.parent().unwrap_or(Path::new("")).to_owned();
        let picked = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.asking.set(false);
                match picked {
                    Ok(Ok(Some(path))) => d.save_to(&path),
                    Ok(Err(e)) => say(format!("{name:?} is not saved: {e}"), window, cx),
                    _ => say(format!("{name:?} is not saved."), window, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn downloaded(&self, done: Done, window: &mut Window, cx: &mut Context<Self>) {
        let text = match done {
            Done::Saved(p) => format!("Saved {}. pabrica does not open it.", p.display()),
            Done::Failed(p) => format!("The download of {} did not finish.", p.display()),
            Done::Refused => "pabrica cannot save files from pages here. Open the page in the \
                              browser to download it."
                .into(),
        };
        say(text, window, cx);
    }
}

#[cfg(windows)]
pub mod native {
    use std::path::PathBuf;

    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
        COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS, ICoreWebView2_4,
        ICoreWebView2DownloadStartingEventArgs,
    };
    use webview2_com::{
        CoTaskMemPWSTR, DownloadStartingEventHandler, StateChangedEventHandler, take_pwstr,
    };
    use windows_core::{Interface as _, PWSTR, Result};
    use wry::WebViewExtWindows as _;

    use super::{Done, Download};

    /// Asks `ask` about each download, and tells `done` how one that was allowed ended.
    pub fn watch(
        view: &wry::WebView,
        ask: impl Fn(Download) + 'static,
        done: impl Fn(Done) + Clone + 'static,
    ) -> Result<()> {
        let handler = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                ask(starting(args, done.clone())?);
            }
            Ok(())
        }));
        let mut token = 0;
        // SAFETY: the web view is alive here, and keeps the handler for its own lifetime.
        unsafe {
            let view = view.webview().cast::<ICoreWebView2_4>()?;
            view.add_DownloadStarting(&handler, &mut token)
        }
    }

    fn starting(
        args: ICoreWebView2DownloadStartingEventArgs,
        done: impl Fn(Done) + 'static,
    ) -> Result<Download> {
        let mut path = PWSTR::null();
        // SAFETY: `path` is a local that the browser fills and `take_pwstr` frees.
        let (wanted, wait) = unsafe {
            // Cancelled unless I pick a place, also when a call below fails.
            args.SetCancel(true)?;
            args.SetHandled(true)?;
            args.ResultFilePath(&mut path)?;
            (PathBuf::from(take_pwstr(path)), args.GetDeferral()?)
        };
        Ok(Download::new(wanted, move |to| {
            // SAFETY: the deferral keeps `args` valid until `Complete`.
            let answered = unsafe {
                let allowed = to.map_or(Ok(()), |to| allow(&args, to.to_owned(), done));
                allowed.and(wait.Complete())
            };
            if let Err(e) = answered {
                eprintln!("pabrica: web view: {e}");
            }
        }))
    }

    /// # Safety
    /// `args` must be inside its event or its deferral.
    unsafe fn allow(
        args: &ICoreWebView2DownloadStartingEventArgs,
        to: PathBuf,
        done: impl Fn(Done) + 'static,
    ) -> Result<()> {
        let text = to.to_string_lossy().into_owned();
        let ended = StateChangedEventHandler::create(Box::new(move |download, _| {
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            if let Some(d) = download {
                // SAFETY: it writes to a local.
                unsafe { d.State(&mut state)? };
            }
            match state {
                COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS => {}
                COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => done(Done::Saved(to.clone())),
                _ => done(Done::Failed(to.clone())),
            }
            Ok(())
        }));
        let mut token = 0;
        let path = CoTaskMemPWSTR::from(text.as_str());
        unsafe {
            args.DownloadOperation()?
                .add_StateChanged(&ended, &mut token)?;
            args.SetResultFilePath(*path.as_ref().as_pcwstr())?;
            args.SetCancel(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use gpui_component::Root;

    use super::*;

    type Answers = Rc<RefCell<Vec<Option<PathBuf>>>>;

    fn file(name: &str, answers: &Answers) -> Download {
        let answers = answers.clone();
        Download::new(Path::new("/downloads").join(name), move |to| {
            answers.borrow_mut().push(to.map(Path::to_owned))
        })
    }

    fn pane(app: &mut TestAppContext) -> (gpui::Entity<WebPane>, &mut VisualTestContext) {
        app.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(super::super::KeepTabs);
        });
        let mut pane = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let url = "https://example.com/a".to_owned();
            pane = Some(cx.new(|cx| WebPane::new(url, window, cx)));
            Root::new(cx.new(|_| gpui::Empty), window, cx)
        });
        (pane.unwrap(), cx)
    }

    #[test]
    fn a_download_goes_only_where_i_say() {
        let mut app = TestAppContext::single();
        let (pane, cx) = pane(&mut app);
        let answers = Answers::default();
        pane.update_in(cx, |p, w, cx| p.download(file("a.zip", &answers), w, cx));
        cx.run_until_parked();
        assert!(answers.borrow().is_empty(), "it waits for me");
        // A page that sends more while the question is open gets no second one.
        pane.update_in(cx, |p, w, cx| p.download(file("b.exe", &answers), w, cx));
        assert_eq!(answers.take(), [None]);
        let to = PathBuf::from("/mine/c.zip");
        cx.simulate_new_path_selection(|folder| {
            assert_eq!(folder, Path::new("/downloads"));
            Some(to.clone())
        });
        cx.run_until_parked();
        assert_eq!(answers.take(), [Some(to)]);
        assert!(!cx.did_prompt_for_new_path());
        // Cancel in the dialog writes nothing, and the next file is asked about again.
        pane.update_in(cx, |p, w, cx| p.download(file("d.zip", &answers), w, cx));
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert_eq!(answers.take(), [None]);
    }

    #[test]
    fn a_page_out_of_sight_cannot_download() {
        let mut app = TestAppContext::single();
        let (pane, cx) = pane(&mut app);
        let answers = Answers::default();
        pane.update_in(cx, |p, w, cx| {
            p.set_shown(false);
            p.download(file("a.zip", &answers), w, cx);
        });
        assert!(!cx.did_prompt_for_new_path());
        assert_eq!(answers.take(), [None]);
        let said = cx.update(|w, cx| w.notifications(cx).len());
        assert_eq!(said, 1, "it says why");
    }
}
