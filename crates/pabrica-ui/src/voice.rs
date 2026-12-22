//! Microphone mode in the window: hold Space to talk, the listening line, the model download,
//! and reading spoken questions' answers aloud. The audio work is in `pabrica-voice`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, BorrowAppContext as _, Context, Entity, EventEmitter, IntoElement,
    Keystroke, ParentElement, Render, Styled, Task, Window, div, px,
};
use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_config::VoiceConfig;
use pabrica_core::{Command, EngineHandle, Event, Reply, Topic, Topics};
use pabrica_voice::{Key, Model, Ptt, PushToTalk, Recording, Speaker, Transcriber};

/// How long a short note ("Heard nothing.") stays up.
const NOTE_FOR: Duration = Duration::from_secs(5);
/// The Settings test records this long.
const TEST_FOR: Duration = Duration::from_secs(4);

/// What the window should do after a key.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceEvent {
    /// Space was held long enough: close the leader menu its press opened.
    Listening,
    /// What was said: ask it in a new Ask Claude chat.
    Ask(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Idle,
    Listening,
    Transcribing,
    /// A line that hides after a few seconds, such as "Heard nothing.".
    Note(String),
}

/// The voice settings the chat panel reads to speak an answer.
struct Speech {
    speaker: Option<Speaker>,
    on: bool,
}
impl gpui::Global for Speech {}

/// The window's one [`Voice`], for the Settings section.
struct VoiceGlobal(Entity<Voice>);
impl gpui::Global for VoiceGlobal {}

/// Reads the first sentence of a spoken question's answer aloud, if Settings allows it.
pub fn speak_answer(markdown: &str, cx: &mut App) {
    let Some(s) = cx.try_global::<Speech>() else {
        return;
    };
    if s.on
        && let Some(sp) = &s.speaker
    {
        sp.say(pabrica_voice::first_sentence(markdown));
    }
}

/// Stops reading aloud, e.g. when a new question starts.
pub fn stop_speaking(cx: &App) {
    if let Some(sp) = cx.try_global::<Speech>().and_then(|s| s.speaker.as_ref()) {
        sp.stop();
    }
}

pub struct Voice {
    engine: EngineHandle,
    config: VoiceConfig,
    proxy: Option<String>,
    data_dir: PathBuf,
    ptt: PushToTalk,
    vim: bool,
    recording: Option<Recording>,
    phase: Phase,
    /// The Settings test is recording: show the words instead of asking Claude.
    testing: bool,
    /// Bytes done and total while the model downloads.
    download: Option<(u64, u64)>,
    /// The last download or test result, shown in Settings.
    last: Option<String>,
    /// The loaded model, kept between questions since loading takes a second or two.
    transcriber: Arc<Mutex<Option<(Model, Transcriber)>>>,
    _events: Task<()>,
    timer: Option<Task<()>>,
}

impl EventEmitter<VoiceEvent> for Voice {}

impl Voice {
    /// Makes the window's voice and keeps it reachable for Settings.
    pub fn install(engine: EngineHandle, cx: &mut App) -> Entity<Voice> {
        let voice = cx.new(|cx| Voice::new(engine, cx));
        cx.set_global(VoiceGlobal(voice.clone()));
        let speaker = Speaker::start()
            .inspect_err(|e| eprintln!("pabrica: text to speech: {e}"))
            .ok();
        cx.set_global(Speech { speaker, on: false });
        voice
    }

    fn new(engine: EngineHandle, cx: &mut Context<Self>) -> Self {
        let events = engine.subscribe(Topics::of(&[Topic::Config]));
        let watch = cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv_async().await {
                if matches!(ev, Event::ConfigChanged)
                    && this.update(cx, |v, cx| v.load_config(cx)).is_err()
                {
                    break;
                }
            }
        });
        let v = Self {
            engine,
            config: VoiceConfig::default(),
            proxy: None,
            data_dir: pabrica_config::Paths::from_system().data_dir,
            ptt: PushToTalk::new(false),
            vim: false,
            recording: None,
            phase: Phase::Idle,
            testing: false,
            download: None,
            last: None,
            transcriber: Arc::default(),
            _events: watch,
            timer: None,
        };
        v.load_config(cx);
        v
    }

    fn load_config(&self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Reply::Config(v)) = engine.call(Command::ConfigGet).await else {
                return;
            };
            let config: VoiceConfig =
                serde_json::from_value(v["voice"].clone()).unwrap_or_default();
            let proxy = v["network"]["proxy"].as_str().map(str::to_owned);
            let _ = this.update(cx, |this, cx| {
                if !config.enabled {
                    this.cancel(cx);
                }
                cx.update_global::<Speech, _>(|s, _| s.on = config.enabled && config.speak_answers);
                this.config = config;
                this.proxy = proxy;
                cx.notify();
            });
        })
        .detach();
    }

    fn model(&self) -> Model {
        match self.config.model {
            pabrica_config::VoiceModel::TinyEn => Model::TinyEn,
            pabrica_config::VoiceModel::BaseEn => Model::BaseEn,
            pabrica_config::VoiceModel::SmallEn => Model::SmallEn,
        }
    }

    /// A key went down. `typing`: the focus is in a text box or terminal, where Space types.
    pub fn key_down(&mut self, ks: &Keystroke, typing: bool, cx: &mut Context<Self>) -> Ptt {
        if !self.config.enabled {
            return Ptt::Pass;
        }
        let key = match ks.key.as_str() {
            "space" if !ks.modifiers.modified() => Key::Space,
            "escape" => Key::Escape,
            _ => Key::Other,
        };
        if key == Key::Space && typing && !self.ptt.talking() {
            return Ptt::Pass;
        }
        if key == Key::Space && self.ptt.due().is_none() && !self.ptt.talking() {
            let vim = crate::keymap::ActiveKeys::get(cx).vim();
            if vim != self.vim {
                self.vim = vim;
                self.ptt = PushToTalk::new(vim);
            }
        }
        let now = Instant::now();
        let out = self.ptt.key_down(key, now);
        match out {
            Ptt::Pass if key == Key::Space => self.arm(now, cx),
            Ptt::Cancel => self.drop_recording(cx),
            _ => {}
        }
        out
    }

    /// A key came up: Space ends the recording and sends it.
    pub fn key_up(&mut self, ks: &Keystroke, cx: &mut Context<Self>) {
        if ks.key == "space" && self.ptt.space_up(Instant::now()) == Ptt::Stop {
            self.timer = None;
            self.finish(cx);
        }
    }

    /// The window lost focus: Space's key-up will not come, so drop the recording.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.ptt.cancel() == Ptt::Cancel || (self.recording.is_some() && !self.testing) {
            self.drop_recording(cx);
        }
    }

    /// Waits out the hold, then opens the microphone if Space is still down on its own.
    fn arm(&mut self, now: Instant, cx: &mut Context<Self>) {
        let Some(due) = self.ptt.due() else {
            return;
        };
        let wait = due.saturating_duration_since(now);
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |v, cx| {
                if v.ptt.tick(Instant::now()) == Ptt::Start {
                    v.start(cx);
                }
            });
        }));
    }

    /// The hold counts. Space stays ours until it comes up, even when the microphone cannot open.
    fn start(&mut self, cx: &mut Context<Self>) {
        cx.emit(VoiceEvent::Listening);
        let model = self.model();
        if !pabrica_voice::BUILT_IN {
            return self.note(pabrica_voice::VoiceError::NotBuilt.to_string(), cx);
        }
        if !model.is_ready(&self.data_dir) {
            return self.download_model(cx);
        }
        stop_speaking(cx);
        match Recording::start() {
            Ok(r) => {
                self.recording = Some(r);
                self.phase = Phase::Listening;
                self.preload(model, cx);
                self.meter(cx);
            }
            Err(e) => self.note(e.to_string(), cx),
        }
        cx.notify();
    }

    /// Redraws the level meter while the microphone is open.
    fn meter(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let open = this
                    .update(cx, |v, cx| {
                        cx.notify();
                        v.phase == Phase::Listening
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
            }
        })
        .detach();
    }

    /// Loads the model while you talk, so it is ready when you let go.
    fn preload(&self, model: Model, cx: &mut Context<Self>) {
        let (slot, path) = (self.transcriber.clone(), model.path(&self.data_dir));
        cx.background_spawn(async move {
            drop(loaded(&slot, model, &path));
        })
        .detach();
    }

    fn drop_recording(&mut self, cx: &mut Context<Self>) {
        self.timer = None;
        self.recording = None;
        self.testing = false;
        if matches!(self.phase, Phase::Listening) {
            self.phase = Phase::Idle;
        }
        cx.notify();
    }

    /// Stops recording and turns the audio into text off the UI thread.
    fn finish(&mut self, cx: &mut Context<Self>) {
        let Some(rec) = self.recording.take() else {
            return;
        };
        self.phase = Phase::Transcribing;
        cx.notify();
        let model = self.model();
        let (slot, path) = (self.transcriber.clone(), model.path(&self.data_dir));
        let testing = std::mem::take(&mut self.testing);
        let work = cx.background_spawn(async move {
            let audio = rec.finish().map_err(|e| e.to_string())?;
            if audio.len() < pabrica_voice::MIN_SAMPLES {
                return Ok(String::new());
            }
            let guard = loaded(&slot, model, &path)?;
            let (_, t) = guard.as_ref().ok_or("the model did not load")?;
            t.transcribe(&audio).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let heard: Result<String, String> = work.await;
            let _ = this.update(cx, |v, cx| {
                v.phase = Phase::Idle;
                match heard {
                    Ok(text) if text.is_empty() => v.note("Heard nothing.".into(), cx),
                    Ok(text) if testing => {
                        v.last = Some(format!("Heard: \u{201c}{text}\u{201d}"));
                        v.note(format!("Heard: {text}"), cx);
                    }
                    Ok(text) => cx.emit(VoiceEvent::Ask(text)),
                    Err(e) => {
                        if testing {
                            v.last = Some(e.clone());
                        }
                        v.note(e, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetches the model into `<data>/models`, showing progress in the listening line.
    pub fn download_model(&mut self, cx: &mut Context<Self>) {
        if self.download.is_some() {
            return;
        }
        let model = self.model();
        self.download = Some((0, model.size()));
        self.phase = Phase::Idle;
        cx.notify();
        let (tx, rx) = flume::unbounded::<(u64, u64)>();
        let (dir, proxy) = (self.data_dir.clone(), self.proxy.clone());
        let (done_tx, done_rx) = flume::bounded::<Result<PathBuf, String>>(1);
        let spawned = std::thread::Builder::new()
            .name("pabrica-model".into())
            .spawn(move || {
                let r = pabrica_voice::fetch_model(model, &dir, proxy, |d, t| {
                    let _ = tx.send((d, t));
                });
                let _ = done_tx.send(r.map_err(|e| e.to_string()));
            });
        if let Err(e) = spawned {
            self.download = None;
            return self.note(e.to_string(), cx);
        }
        cx.spawn(async move |this, cx| {
            while let Ok(p) = rx.recv_async().await {
                if this
                    .update(cx, |v, cx| {
                        v.download = Some(p);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let r = done_rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("the download stopped".into()));
            let _ = this.update(cx, |v, cx| {
                v.download = None;
                let msg = match r {
                    Ok(_) => format!(
                        "Speech model {} is ready. Hold Space to talk.",
                        model.slug()
                    ),
                    Err(e) => e,
                };
                v.last = Some(msg.clone());
                v.note(msg, cx);
            });
        })
        .detach();
    }

    /// The Settings test: records a few seconds and shows the words, without asking Claude.
    pub fn test(&mut self, cx: &mut Context<Self>) {
        if !pabrica_voice::BUILT_IN {
            self.last = Some(pabrica_voice::VoiceError::NotBuilt.to_string());
            return cx.notify();
        }
        if self.recording.is_some() || self.phase == Phase::Transcribing {
            return;
        }
        let model = self.model();
        if !model.is_ready(&self.data_dir) {
            return self.download_model(cx);
        }
        match Recording::start() {
            Ok(r) => {
                self.recording = Some(r);
                self.testing = true;
                self.phase = Phase::Listening;
                self.last = Some("Listening: say something…".into());
                self.preload(model, cx);
                self.meter(cx);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TEST_FOR).await;
                    let _ = this.update(cx, |v, cx| {
                        if v.testing {
                            v.finish(cx);
                        }
                    });
                })
                .detach();
            }
            Err(e) => self.last = Some(e.to_string()),
        }
        cx.notify();
    }

    fn note(&mut self, text: String, cx: &mut Context<Self>) {
        self.phase = Phase::Note(text.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTE_FOR).await;
            let _ = this.update(cx, |v, cx| {
                if v.phase == Phase::Note(text) {
                    v.phase = Phase::Idle;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The line the window shows at the bottom, or `None` when there is nothing to say.
    fn line(&self) -> Option<String> {
        if let Some((done, total)) = self.download {
            return Some(download_line(self.model(), done, total));
        }
        match &self.phase {
            Phase::Idle => None,
            Phase::Listening if self.testing => Some("Testing the microphone…".into()),
            Phase::Listening => Some("Listening… let go of Space to ask, Esc to cancel".into()),
            Phase::Transcribing => Some("Working out what you said…".into()),
            Phase::Note(n) => Some(n.clone()),
        }
    }
}

/// The model, loading it into `slot` first if it is not the one there.
fn loaded<'a>(
    slot: &'a Mutex<Option<(Model, Transcriber)>>,
    model: Model,
    path: &std::path::Path,
) -> Result<std::sync::MutexGuard<'a, Option<(Model, Transcriber)>>, String> {
    let mut guard = slot.lock().map_err(|_| "the model lock was poisoned")?;
    if guard.as_ref().is_none_or(|(m, _)| *m != model) {
        *guard = Some((model, Transcriber::load(path).map_err(|e| e.to_string())?));
    }
    Ok(guard)
}

/// "Downloading the speech model base.en: 34% (50 of 148 MB)".
pub fn download_line(model: Model, done: u64, total: u64) -> String {
    let mb = |b: u64| b / 1_000_000;
    let pct = (done * 100).checked_div(total).unwrap_or(0);
    format!(
        "Downloading the speech model {}: {pct}% ({} of {} MB)",
        model.slug(),
        mb(done),
        mb(total)
    )
}

impl Render for Voice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(line) = self.line() else {
            return div();
        };
        let theme = cx.theme();
        let listening = self.phase == Phase::Listening;
        let level = self.recording.as_ref().map_or(0.0, Recording::level);
        let dot = div().size(px(10.)).rounded_full().bg(if listening {
            theme.danger
        } else {
            theme.muted_foreground
        });
        let meter = listening.then(|| {
            div()
                .w(px(60.))
                .h(px(4.))
                .rounded_sm()
                .bg(theme.muted)
                .child(
                    div()
                        .h_full()
                        .rounded_sm()
                        .bg(theme.primary)
                        .w(px(60. * level.clamp(0.0, 1.0))),
                )
        });
        div()
            .absolute()
            .bottom(px(24.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                h_flex()
                    .relative()
                    .child(crate::webview::cover::mark())
                    .gap_2()
                    .items_center()
                    .px_4()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .text_sm()
                    .shadow_lg()
                    .child(dot)
                    .child(line)
                    .children(meter),
            )
    }
}

/// Settings → Microphone: build and model status, Download and Test.
pub fn settings_panel(cx: &mut App) -> Option<impl IntoElement + use<>> {
    let voice = cx.try_global::<VoiceGlobal>()?.0.clone();
    let v = voice.read(cx);
    let theme = cx.theme();
    let model = v.model();
    let ready = model.is_ready(&v.data_dir);
    let mb = model.size() / 1_000_000;
    let build = if pabrica_voice::BUILT_IN {
        "Speech to text is built in (whisper.cpp, on this PC).".to_owned()
    } else {
        "This build has no speech to text. Build pabrica with `--features voice`: it needs CMake, \
         a C++ compiler and LLVM's libclang (set LIBCLANG_PATH)."
            .to_owned()
    };
    let status = match v.download {
        Some((d, t)) => download_line(model, d, t),
        None if ready => format!("Model {} is downloaded ({mb} MB).", model.slug()),
        None => format!(
            "Model {} is not downloaded yet ({mb} MB). It downloads on the first hold of Space, or now.",
            model.slug()
        ),
    };
    let busy = v.download.is_some() || v.recording.is_some() || v.phase == Phase::Transcribing;
    let enabled = v.config.enabled;
    let last = v.last.clone();
    let muted = theme.muted_foreground;
    let (dl, test) = (voice.clone(), voice);
    let buttons = h_flex()
        .gap_2()
        .when(!ready && pabrica_voice::BUILT_IN, |row| {
            row.child(
                Button::new("voice-download")
                    .label(format!("Download {} ({mb} MB)", model.slug()))
                    .small()
                    .outline()
                    .disabled(busy)
                    .on_click(move |_, _, cx| dl.update(cx, |v, cx| v.download_model(cx))),
            )
        })
        .child(
            Button::new("voice-test")
                .label("Test the microphone")
                .small()
                .primary()
                .disabled(busy || !enabled)
                .on_click(move |_, _, cx| test.update(cx, |v, cx| v.test(cx))),
        );
    Some(
        v_flex()
            .gap_2()
            .py_2()
            .text_sm()
            .child(div().text_color(muted).child(build))
            .child(div().child(status))
            .child(buttons)
            .children(last.map(|l| div().text_color(muted).child(l))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_line_shows_percent_and_megabytes() {
        assert_eq!(
            download_line(Model::BaseEn, 50_000_000, 147_964_211),
            "Downloading the speech model base.en: 33% (50 of 147 MB)"
        );
        assert_eq!(
            download_line(Model::TinyEn, 0, 0),
            "Downloading the speech model tiny.en: 0% (0 of 0 MB)"
        );
    }
}
