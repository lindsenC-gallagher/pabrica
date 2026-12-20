# Microphone mode: which speech libraries to use

**Recommendation:** record with `cpal`, turn speech into text on this PC with `whisper-rs` (whisper.cpp), and read answers aloud with the `tts` crate. Nothing leaves the PC, and all three also work on Linux.

Status: a write-up only (2026-12-21). Nothing is built yet. Later.md item 9 asked for this first step.

## What the feature needs

- **Hold Space to talk.** In vim style, Space is the leader, so a hold must last longer than a leader press (say 300 ms) before it counts as talking.
- **Each hold opens a new Ask Claude chat**, with the words as its prompt.
- **The answer shows as text, and can be read aloud.**
- **Short phrases** such as "Go to board" or "Scroll down" must work, not only long sentences.

## Speech to text

| Option | Runs where | Accuracy | Cost to ship | Platforms |
|---|---|---|---|---|
| **`whisper-rs` 0.16 (whisper.cpp)** | On this PC | High, even with accents and jargon | A model file to download once (`base.en` is about 140 MB, `tiny.en` about 75 MB). A C++ build step. | Windows, Linux, macOS |
| **Windows `SpeechRecognizer`** (WinRT, through the `windows` crate) | On this PC, or Microsoft's cloud for dictation | Fair for commands. Free dictation needs the "online speech" privacy setting on. | Nothing to download | Windows only |
| A cloud API | Someone else's server | High | An account, a key and network calls | Any |

**Pick `whisper-rs`.** It is accurate on tech words like "PR", "Kubernetes" and branch names, works offline, and needs no account. The model downloads on first use, after the user says yes, into `<data>/models/`. Start with `base.en`, and let Settings switch to `tiny.en` on slow PCs. GPU features (`vulkan`, `cuda`) stay off at first.

The Windows recogniser is the fallback if the build step or the download proves too heavy. It is Windows-only, and dictation may send audio to Microsoft, which a work PC may not allow.

## Recording

**Pick `cpal` 0.18** (Apache-2.0). It is the standard Rust audio crate on WASAPI (Windows) and ALSA or PulseAudio (Linux). Record 16 kHz mono while Space is held, as whisper expects, then hand the buffer to whisper on a background thread.

## Text to speech

**Pick `tts` 0.26** (MIT). It wraps Windows' own voices (WinRT) and speech-dispatcher on Linux. Turn off its default features on Windows, so it does not pull in the Linux library. Reading aloud is off by default, with a switch in Settings.

## Open questions for the user

1. Is a 75 to 140 MB model download acceptable, or must it be the Windows recogniser with no download?
2. Should a spoken answer read the whole reply, or only its first sentence?
3. Push-to-talk only, or also a wake word later? A wake word needs a mic always open, so this write-up assumes push-to-talk.

## Not checked yet

- That whisper.cpp builds with this repo's toolchain (Rust 1.100.1, `rust-lld`) on Windows.
- How long `base.en` takes for a 3-second phrase on the build PC. The target is under one second.
