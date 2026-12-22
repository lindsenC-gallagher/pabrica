//! `voice.*`: microphone mode. Hold Space to ask Claude out loud.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    /// Hold Space to talk. Off by default: the model is a download and the mic needs consent.
    pub enabled: bool,
    /// The whisper model: `tiny.en`, `base.en` or `small.en`.
    pub model: VoiceModel,
    /// Read the first sentence of an answer to a spoken question aloud.
    pub speak_answers: bool,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: VoiceModel::BaseEn,
            speak_answers: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VoiceModel {
    #[serde(rename = "tiny.en")]
    TinyEn,
    #[default]
    #[serde(rename = "base.en")]
    BaseEn,
    #[serde(rename = "small.en")]
    SmallEn,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_with_base_en() {
        let c: VoiceConfig = serde_saphyr::from_str("{}").unwrap();
        assert_eq!(c, VoiceConfig::default());
        assert!(!c.enabled && c.speak_answers);
    }

    #[test]
    fn reads_the_model_by_its_file_name() {
        let c: VoiceConfig = serde_saphyr::from_str("enabled: true\nmodel: small.en").unwrap();
        assert_eq!((c.enabled, c.model), (true, VoiceModel::SmallEn));
        assert_eq!(serde_json::to_value(VoiceModel::TinyEn).unwrap(), "tiny.en");
    }
}
