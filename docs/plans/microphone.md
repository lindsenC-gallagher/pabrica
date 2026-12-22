# Microphone mode: which speech libraries to use

**Recommendation:** record with `cpal`, turn speech into text on this PC with `whisper-rs` (whisper.cpp), and read answers aloud with the `tts` crate. Nothing leaves the PC, and all three also work on Linux.

Status: built (2026-12-22). See "Built" at the end, and "Microphone mode" in `docs/specs/chat.md`.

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

**Pick `tts` 0.26** (MIT). It wraps Windows' own voices (WinRT) and speech-dispatcher on Linux. Turn off its default features on Windows, so it does not pull in the Linux library. Reading aloud has its own switch in Settings. It is on by default, since microphone mode itself starts off.

## Decided (2026-12-21)

1. **Model download is fine:** `whisper-rs`, not the Windows recogniser.
2. **Speak the first sentence only.** The full reply shows as text.
3. **Push-to-talk only.** No wake word, so the mic is never left open.

## Built (2026-12-22)

- **Done:** push-to-talk on Space, capture, 16 kHz resampling, the model download, Settings → Microphone, a new chat per question, and the first sentence read aloud. Details are in `docs/specs/chat.md` under "Microphone mode".
- **Hold times:** 300 ms in default style, 450 ms in vim style. The microphone opens only after the hold, so a tap never touches it.
- **Speech to text is behind the `voice` feature, off by default.** whisper-rs builds whisper.cpp from source, and on the build PC it does not build yet:
  - **CMake:** found inside Visual Studio 18 (`Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe`), but not on `PATH`. Set `CMAKE` to it, or install CMake.
  - **libclang is missing.** whisper-rs-sys runs bindgen, which needs `libclang.dll`. Visual Studio's LLVM folder has only clang-format and clang-tidy. Install LLVM (`winget install LLVM.LLVM`) and set `LIBCLANG_PATH` to its `bin` folder.
  - The crate's bundled bindings are Linux ones and fail on Windows, so `WHISPER_DONT_GENERATE_BINDINGS` is no way round it.
  - **Then:** `cargo build --features voice`. Without the feature, holding Space says the build has no speech to text.
- **Not checked yet:** the whisper code path compiled or ran on this PC, for the reason above. How long `base.en` takes for a 3-second phrase (target under one second).
