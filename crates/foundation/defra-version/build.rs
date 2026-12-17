use std::env;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Express `target` relative to `base` so `cargo:rerun-if-changed` avoids baking
/// checkout-specific absolute paths into build metadata / compiler caches.
fn relative_path(base: &Path, target: &Path) -> PathBuf {
    let base_components: Vec<_> = base.components().collect();
    let target_components: Vec<_> = target.components().collect();
    let common = base_components
        .iter()
        .zip(&target_components)
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return target.to_path_buf();
    }
    let mut out = PathBuf::new();
    for component in &base_components[common..] {
        if matches!(component, Component::Normal(_)) {
            out.push("..");
        }
    }
    for component in &target_components[common..] {
        out.push(component.as_os_str());
    }
    out
}

/// Emitting a path that does not exist would leave the build script permanently dirty,
/// rebuilding every dependent crate on every build.
fn rerun_if_exists(manifest_dir: &Path, path: &str) {
    let target = Path::new(path);
    if target.exists() {
        let emitted = if target.is_absolute() {
            let rel = relative_path(manifest_dir, target);
            if manifest_dir.join(&rel).exists() {
                rel
            } else {
                target.to_path_buf()
            }
        } else {
            target.to_path_buf()
        };
        println!("cargo:rerun-if-changed={}", emitted.display());
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=DEFRA_VERSION_GIT_COMMIT_OVERRIDE");
    println!("cargo:rerun-if-env-changed=DEFRA_VERSION_BUILD_DATE_OVERRIDE");

    let commit_override = env::var("DEFRA_VERSION_GIT_COMMIT_OVERRIDE")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let date_override = env::var("DEFRA_VERSION_BUILD_DATE_OVERRIDE")
        .ok()
        .filter(|value| !value.trim().is_empty());

    // Only watch git metadata when at least one git-derived value is live.
    if commit_override.is_none() || date_override.is_none() {
        let manifest_dir =
            PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        for entry in ["HEAD", "refs/heads", "packed-refs", "reftable"] {
            if let Some(path) = git(&["rev-parse", "--git-path", entry]) {
                rerun_if_exists(&manifest_dir, &path);
            }
        }
        if let Some(dir) = git(&["rev-parse", "--git-common-dir"]) {
            rerun_if_exists(&manifest_dir, &format!("{dir}/reftable"));
        }
    }

    let commit = commit_override
        .or_else(|| git(&["rev-parse", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_string());
    let date = date_override
        .or_else(|| git(&["show", "-s", "--date=short", "--format=%cd", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=GIT_COMMIT={}", commit.trim());
    println!("cargo:rustc-env=BUILD_DATE={}", date.trim());
    println!("cargo:rustc-env=RUSTC_VERSION={}", rustc_version());
}

/// The version of the compiler building this crate (`1.100.0` from `rustc 1.100.0 (… …)`), as
/// Go's version string names the Go toolchain that built it.
fn rustc_version() -> String {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .nth(1)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "unknown".to_string())
}
