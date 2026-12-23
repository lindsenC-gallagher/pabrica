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
- **Speech to text is behind the `voice` feature, off by default.** whisper-rs builds whisper.cpp from source, so it needs CMake, Visual Studio's C++ tools and LLVM. A default feature would stop the build on a PC without them.
- **Build with it (2026-12-23):**
  1. Once per PC: `winget install Kitware.CMake`, then `winget install LLVM.LLVM`.
  2. `pwsh scripts/cargo-voice.ps1 build`, or `build --release`. `scripts/watch.ps1` uses the same script. When a tool is missing, it says which and builds without speech to text.
- **Why a script and not `LIBCLANG_PATH`:** libclang is found without it. The trouble is headers. LLVM 23.1.7's libclang looks for its own in a relative folder, and clang does not find Visual Studio on this PC. The script finds both and passes them to bindgen for that one run (`BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_msvc`).
- **Keep the target folder's path short:** 70 characters at most. CMake's compiler test makes paths about 178 characters longer, and past Windows' 260 it fails with `MSB6003` and `DirectoryNotFoundException`. The script checks this first and asks for a shorter `CARGO_TARGET_DIR`.
- **bindgen fails quietly:** it falls back to the crate's Linux bindings, and the build then stops on "attempt to compute `12_usize - 16_usize`". That error means the headers were not found.
- **Checked (2026-12-23):** `base.en` turned a 3.4-second synthetic phrase into the right words except one ("poll" for "pull"). It took 1.3 to 3.5 seconds with other builds running, and the target is under one second. Not measured on an idle PC, and not tried with a real microphone.
