//! pabrica-voice: microphone mode. Push-to-talk timing, capture, the whisper model download,
//! speech to text and reading answers aloud. See `docs/plans/microphone.md`.

mod capture;
mod hold;
mod model;
mod resample;
mod sentence;
mod speak;
mod stt;

pub use capture::{MAX_LENGTH, Recording};
pub use hold::{HOLD, HOLD_VIM, Key, Ptt, PushToTalk};
pub use model::{Download, Model, fetch_model, sha256_of};
pub use resample::{WHISPER_HZ, for_whisper, resample, to_mono};
pub use sentence::first_sentence;
pub use speak::Speaker;
pub use stt::{BUILT_IN, MIN_SAMPLES, Transcriber, clean};

#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    #[error("microphone: {0}")]
    Mic(String),
    #[error("model download: {0}")]
    Download(String),
    #[error("the model download did not match its checksum, so it was deleted")]
    Checksum,
    #[error("speech to text: {0}")]
    Transcribe(String),
    /// Built without the `voice` feature: whisper.cpp needs CMake, a C++ compiler and libclang.
    #[error("this build has no speech to text (build with --features voice)")]
    NotBuilt,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
