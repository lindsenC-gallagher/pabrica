//! Reads text aloud with the OS voices: WinRT on Windows, speech-dispatcher on Linux.

use std::sync::mpsc;

/// What the speech thread is asked to do.
enum Say {
    Text(String),
    Stop,
}

/// Speaks on its own thread, so a slow voice never holds up the window. Each new text cuts
/// off the one before.
pub struct Speaker {
    tx: mpsc::Sender<Say>,
}

impl Speaker {
    /// Starts the speech thread. The voice opens on first use; a failure is printed once.
    pub fn start() -> std::io::Result<Speaker> {
        let (tx, rx) = mpsc::channel::<Say>();
        std::thread::Builder::new()
            .name("pabrica-tts".into())
            .spawn(move || {
                let mut tts: Option<tts::Tts> = None;
                let mut failed = false;
                while let Ok(say) = rx.recv() {
                    if tts.is_none() && !failed {
                        match tts::Tts::default() {
                            Ok(t) => tts = Some(t),
                            Err(e) => {
                                failed = true;
                                eprintln!("pabrica: text to speech: {e}");
                            }
                        }
                    }
                    let Some(t) = tts.as_mut() else { continue };
                    let done = match say {
                        Say::Text(s) => t.speak(s, true).map(|_| ()),
                        Say::Stop => t.stop().map(|_| ()),
                    };
                    if let Err(e) = done {
                        eprintln!("pabrica: text to speech: {e}");
                    }
                }
            })?;
        Ok(Speaker { tx })
    }

    pub fn say(&self, text: impl Into<String>) {
        let text = text.into();
        if !text.trim().is_empty() {
            let _ = self.tx.send(Say::Text(text));
        }
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Say::Stop);
    }
}
