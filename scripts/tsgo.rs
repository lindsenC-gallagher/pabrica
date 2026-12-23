//! Bundles Microsoft's native TypeScript (`tsgo`) next to pabrica's binary, for the Files tab's
//! TypeScript language server. Used by `build.rs`; std only, so it needs no build dependency.
//! Downloads the npm package once into a cache with the OS's own `curl` and `tar`, then copies
//! `tsgo` and its `lib.*.d.ts` files to `<target>/<profile>/tsgo/`. Set `PABRICA_NO_TSGO=1` to skip.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The pinned `@typescript/native-preview` version. Bump it to update tsgo.
pub const VERSION: &str = "7.0.0-dev.20260707.2";

/// The npm platform package's suffix for a Rust target, e.g. `win32-x64`.
pub fn platform(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("windows", "x86_64") => "win32-x64",
        ("windows", "aarch64") => "win32-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("macos", "aarch64") => "darwin-arm64",
        _ => return None,
    })
}

/// Puts tsgo in `<bin_dir>/tsgo/`, downloading it into `cache` first if needed.
/// Returns the tsgo program path.
pub fn bundle(bin_dir: &Path, cache: &Path, os: &str, arch: &str) -> Result<PathBuf, String> {
    let plat = platform(os, arch).ok_or(format!("no tsgo build for {os} {arch}"))?;
    let exe = if os == "windows" { "tsgo.exe" } else { "tsgo" };
    let dest = bin_dir.join("tsgo");
    let marker = dest.join("VERSION");
    let want = format!("{VERSION} {plat}");
    if dest.join(exe).is_file() && std::fs::read_to_string(&marker).ok().as_deref() == Some(&want) {
        return Ok(dest.join(exe));
    }
    let unpacked = cache.join(format!("{VERSION}-{plat}"));
    let lib = unpacked.join("package").join("lib");
    if !lib.join(exe).is_file() {
        download(plat, &unpacked)?;
    }
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(&lib).map_err(|e| e.to_string())? {
        let from = entry.map_err(|e| e.to_string())?.path();
        if from.is_file() {
            let to = dest.join(from.file_name().unwrap_or_default());
            std::fs::copy(&from, &to).map_err(|e| format!("{}: {e}", to.display()))?;
        }
    }
    std::fs::write(&marker, want).map_err(|e| e.to_string())?;
    // Dated old like the files beside it: newer than this build, it would make cargo link the app again next time.
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400);
    std::fs::File::options()
        .write(true)
        .open(&marker)
        .and_then(|f| f.set_modified(old))
        .map_err(|e| e.to_string())?;
    Ok(dest.join(exe))
}

fn download(plat: &str, into: &Path) -> Result<(), String> {
    let url = format!(
        "https://registry.npmjs.org/@typescript/native-preview-{plat}/-/native-preview-{plat}-{VERSION}.tgz"
    );
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let tgz = into.join("package.tgz");
    run(Command::new(tool("curl"))
        .args(["-fsSL", "--retry", "2", "-o"])
        .arg(&tgz)
        .arg(&url))?;
    // The OS's tar (bsdtar on Windows) takes drive paths; Git's GNU tar reads `C:` as a host.
    run(Command::new(tool("tar"))
        .arg("-xzf")
        .arg(&tgz)
        .arg("-C")
        .arg(into))?;
    let _ = std::fs::remove_file(&tgz);
    Ok(())
}

/// Windows' own copy of `curl` or `tar` when there is one, else the name on PATH.
fn tool(name: &str) -> PathBuf {
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        let p = PathBuf::from(root)
            .join("System32")
            .join(format!("{name}.exe"));
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(name)
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{cmd:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}
