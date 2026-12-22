//! Speech to text with whisper.cpp, behind the `whisper` feature. Built without it, loading a
//! model says so and nothing else changes.

use std::path::Path;

use crate::VoiceError;

/// Whether this build can turn speech into text.
pub const BUILT_IN: bool = cfg!(feature = "whisper");

/// Audio shorter than this is a slip of the key, not speech.
pub const MIN_SAMPLES: usize = crate::resample::WHISPER_HZ as usize / 4;

/// A loaded model. Loading takes a second or two, so keep one and reuse it.
pub struct Transcriber {
    #[cfg(feature = "whisper")]
    ctx: whisper_rs::WhisperContext,
}

impl Transcriber {
    #[cfg(feature = "whisper")]
    pub fn load(model: &Path) -> Result<Self, VoiceError> {
        // whisper.cpp prints to stderr by default; this routes it nowhere.
        whisper_rs::install_logging_hooks();
        let ctx = whisper_rs::WhisperContext::new_with_params(
            model,
            whisper_rs::WhisperContextParameters::default(),
        )
        .map_err(|e| VoiceError::Transcribe(e.to_string()))?;
        Ok(Self { ctx })
    }

    #[cfg(not(feature = "whisper"))]
    pub fn load(_model: &Path) -> Result<Self, VoiceError> {
        Err(VoiceError::NotBuilt)
    }

    /// The words in 16 kHz mono audio, trimmed. Empty when nothing was said.
    #[cfg(feature = "whisper")]
    pub fn transcribe(&self, audio: &[f32]) -> Result<String, VoiceError> {
        use whisper_rs::{FullParams, SamplingStrategy};
        if audio.len() < MIN_SAMPLES {
            return Ok(String::new());
        }
        let err = |e: whisper_rs::WhisperError| VoiceError::Transcribe(e.to_string());
        let mut state = self.ctx.create_state().map_err(err)?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some("en"));
        params.set_n_threads(threads());
        params.set_no_context(true);
        params.set_single_segment(true);
        params.set_no_timestamps(true);
        params.set_suppress_blank(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        state.full(params, audio).map_err(err)?;
        let text: Vec<String> = state.as_iter().map(|s| s.to_string()).collect();
        Ok(clean(&text.join(" ")))
    }

    #[cfg(not(feature = "whisper"))]
    pub fn transcribe(&self, _audio: &[f32]) -> Result<String, VoiceError> {
        Err(VoiceError::NotBuilt)
    }
}

#[cfg(feature = "whisper")]
fn threads() -> std::os::raw::c_int {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get().min(8))
        .try_into()
        .unwrap_or(4)
}

/// Whisper's text without the markers it writes for silence and noise, such as `[BLANK_AUDIO]`.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_markers_and_extra_spaces_go() {
        assert_eq!(clean(" [BLANK_AUDIO]"), "");
        assert_eq!(
            clean(" Go to board.  (wind blowing) Scroll down."),
            "Go to board. Scroll down."
        );
    }

    #[cfg(feature = "whisper")]
    #[test]
    fn with_the_feature_whisper_answers_for_a_missing_model() {
        assert!(matches!(
            Transcriber::load(Path::new("x.bin")),
            Err(VoiceError::Transcribe(_))
        ));
    }

    #[cfg(not(feature = "whisper"))]
    #[test]
    fn without_the_feature_loading_says_so() {
        assert!(matches!(
            Transcriber::load(Path::new("x.bin")),
            Err(VoiceError::NotBuilt)
        ));
    }
}
