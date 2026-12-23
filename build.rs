#[path = "scripts/tsgo.rs"]
mod tsgo;

fn main() {
    // The commit in the window title; rerun when HEAD moves (a commit or a checkout).
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/logs/HEAD");
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    println!("cargo:rustc-env=PABRICA_GIT_SHA={sha}");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rustc-env=PABRICA_VERSION={}", version());
    bundle_tsgo();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/pabrica.ico");
        embed_resource::compile("assets/pabrica.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
        // Windows gives 1 MB, and a debug build draws big forms with more. Linux and macOS give 8.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bins=/STACK:16777216");
        }
    }
}

/// `Cargo.toml`'s version with the commits since that version line last changed added to the
/// patch: `0.1.0` plus 471 commits is `0.1.471`. Bump major or minor by hand; the count restarts.
fn version() -> String {
    let base = env!("CARGO_PKG_VERSION");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let line = format!("-Sversion = \"{base}\"");
    let count = git(&["log", "-1", "--format=%H", &line, "--", "Cargo.toml"])
        .and_then(|since| git(&["rev-list", "--count", &format!("{since}..HEAD")]))
        .and_then(|n| n.parse::<u64>().ok());
    let mut parts = base.splitn(3, '.');
    match (
        parts.next(),
        parts.next(),
        parts.next().and_then(|p| p.parse::<u64>().ok()),
        count,
    ) {
        (Some(major), Some(minor), Some(patch), Some(n)) => {
            format!("{major}.{minor}.{}", patch + n)
        }
        _ => base.to_owned(),
    }
}

/// Puts tsgo next to the binary for the Files tab (later.md "Built-in TypeScript language
/// server"). Fails soft: without it the tab falls back to `typescript-language-server`.
fn bundle_tsgo() {
    println!("cargo:rerun-if-changed=scripts/tsgo.rs");
    println!("cargo:rerun-if-env-changed=PABRICA_NO_TSGO");
    if std::env::var_os("PABRICA_NO_TSGO").is_some() {
        return;
    }
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    // OUT_DIR is <target>/<profile>/build/..., and what follows build differs between cargo versions.
    let out = std::path::PathBuf::from(var("OUT_DIR"));
    let build = out.ancestors().find(|p| p.ends_with("build"));
    let Some(bin) = build.and_then(|p| p.parent()) else {
        return;
    };
    let Some(target) = bin.parent() else {
        return;
    };
    // Missing, it makes the script run again, so a deleted bundle comes back.
    println!(
        "cargo:rerun-if-changed={}",
        bin.join("tsgo").join("VERSION").display()
    );
    let (os, arch) = (var("CARGO_CFG_TARGET_OS"), var("CARGO_CFG_TARGET_ARCH"));
    if let Err(e) = tsgo::bundle(bin, &target.join("tsgo-cache"), &os, &arch) {
        println!(
            "cargo:warning=tsgo is not bundled ({e}); the Files tab falls back to typescript-language-server"
        );
    }
}
