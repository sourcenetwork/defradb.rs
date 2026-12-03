//! The `set_default` WASM lens module the legacy schema migration tests load.

use std::path::PathBuf;
use std::process::Command;

use regolith::sync::OnceCell;

use crate::workspace_root;

/// The outcome of the one build per process.
static BUILD: OnceCell<Result<(), std::sync::Arc<WasmBuildError>>> = OnceCell::new();

/// Why the test lens could not be built.
#[derive(Debug, thiserror::Error)]
pub enum WasmBuildError {
    #[error("failed to run cargo build for WASM lens: {0}")]
    Run(#[source] std::io::Error),
    #[error("cargo build failed for WASM lens at {} ({status}); is the \
             wasm32-unknown-unknown target installed? \
             Run: rustup target add wasm32-unknown-unknown", directory.display())]
    Failed {
        directory: PathBuf,
        status: std::process::ExitStatus,
    },
    #[error("WASM file not found after build at {}", .0.display())]
    Missing(PathBuf),
}

/// A WASM lens crate built for `wasm32-unknown-unknown` into its own
/// `target` directory.
pub struct WasmLens {
    source_dir: PathBuf,
}

impl WasmLens {
    pub fn new(source_dir: PathBuf) -> Self {
        Self { source_dir }
    }

    /// Build the module, once per process.
    ///
    /// The output is pinned with `--target-dir <source>/target`, which beats an
    /// inherited `CARGO_TARGET_DIR`, so the module lands where
    /// [`Self::module_path`] reads it.
    pub fn build(&self) -> crate::Result<()> {
        // Racing first callers serialize on cargo's target-dir lock, and a
        // repeat build is a cargo no-op.
        BUILD
            .get_or_init_racy(|| self.do_build().map_err(std::sync::Arc::new))
            .clone()
            .map_err(crate::Error::WasmBuild)
    }

    /// The `cargo build` that puts the module at [`Self::wasm_file_path`].
    fn build_command(&self) -> Command {
        let mut cmd = Command::new("cargo");
        cmd.args([
            "build",
            "--target",
            "wasm32-unknown-unknown",
            "--manifest-path",
        ])
        .arg(self.source_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(self.source_dir.join("target"));
        cmd
    }

    fn do_build(&self) -> Result<(), WasmBuildError> {
        let status = self
            .build_command()
            .status()
            .map_err(WasmBuildError::Run)?;
        if !status.success() {
            return Err(WasmBuildError::Failed {
                directory: self.source_dir.clone(),
                status,
            });
        }
        let wasm = self.wasm_file_path();
        if !wasm.exists() {
            return Err(WasmBuildError::Missing(wasm));
        }
        Ok(())
    }

    /// The `file://` URL of the built module.
    pub fn module_path(&self) -> String {
        format!("file://{}", self.wasm_file_path().display())
    }

    /// The built module's bytes.
    pub fn module_bytes(&self) -> Vec<u8> {
        std::fs::read(self.wasm_file_path()).expect("read WASM file")
    }

    /// `<source>/target/wasm32-unknown-unknown/debug/<crate>_lens.wasm`, the
    /// crate name taken from the source directory.
    fn wasm_file_path(&self) -> PathBuf {
        let crate_name = self
            .source_dir
            .file_name()
            .expect("source_dir has no file name")
            .to_string_lossy()
            .replace('-', "_");
        self.source_dir
            .join("target/wasm32-unknown-unknown/debug")
            .join(format!("{crate_name}_lens.wasm"))
    }
}

/// The `set_default` lens in `tools/integration-test/test-lenses`.
pub fn wasm_lens_defra() -> WasmLens {
    WasmLens::new(workspace_root().join("tools/integration-test/test-lenses/set_default"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2350: an inherited `CARGO_TARGET_DIR` (VMs, agent worktrees) must not
    /// move the module away from where the tests read it.
    #[test]
    fn build_ignores_an_inherited_cargo_target_dir() {
        let lens = wasm_lens_defra();
        let stray = lens.source_dir.join("target/stray-cargo-target-dir");
        let _ = std::fs::remove_dir_all(&stray);
        let status = lens
            .build_command()
            .env("CARGO_TARGET_DIR", &stray)
            .status()
            .expect("run cargo build for the WASM lens");
        let strayed = stray
            .join("wasm32-unknown-unknown/debug/set_default_lens.wasm")
            .exists();
        let _ = std::fs::remove_dir_all(&stray);
        assert!(status.success(), "cargo build failed: {status}");
        assert!(!strayed, "the module was built into CARGO_TARGET_DIR");
        assert!(
            lens.wasm_file_path().exists(),
            "no module at {}",
            lens.wasm_file_path().display()
        );
    }
}
