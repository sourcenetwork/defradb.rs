use std::path::{Path, PathBuf};

/// Where the running test binary was built: its target directory, the
/// profile, and that profile's output directory. Cargo puts a test binary in
/// `<target>/<profile dir>/deps/`, and the `dev` profile's directory is `debug`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestBuild {
    pub target_dir: PathBuf,
    pub profile: String,
    pub out_dir: PathBuf,
}

impl TestBuild {
    /// The build of the running test, or `dev` under `<workspace>/target`
    /// when the executable is not in a cargo `deps` directory.
    pub fn current(workspace: &Path) -> Self {
        std::env::current_exe()
            .ok()
            .and_then(|exe| Self::of(&exe))
            .unwrap_or_else(|| Self {
                target_dir: workspace.join("target"),
                profile: "dev".into(),
                out_dir: workspace.join("target/debug"),
            })
    }

    fn of(exe: &Path) -> Option<Self> {
        let deps = exe.parent().filter(|dir| dir.ends_with("deps"))?;
        let out_dir = deps.parent()?;
        let profile = match out_dir.file_name()?.to_str()? {
            "debug" => "dev",
            name => name,
        };
        Some(Self {
            target_dir: out_dir.parent()?.to_path_buf(),
            profile: profile.into(),
            out_dir: out_dir.to_path_buf(),
        })
    }
}

/// Whether the harness was started only to list its tests (`nextest list`,
/// `--list`), which must not build anything.
pub fn listing_tests() -> bool {
    std::env::args().any(|arg| arg == "--list")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_binary_names_its_profile_and_target_dir() {
        let custom = TestBuild::of(Path::new("/w/target/super-dev/deps/p2p-1a2b")).unwrap();
        assert_eq!(
            custom,
            TestBuild {
                target_dir: "/w/target".into(),
                profile: "super-dev".into(),
                out_dir: "/w/target/super-dev".into(),
            }
        );
        let dev = TestBuild::of(Path::new("/shared/debug/deps/p2p-1a2b")).unwrap();
        assert_eq!(dev.profile, "dev");
        assert_eq!(dev.target_dir, PathBuf::from("/shared"));
        assert_eq!(TestBuild::of(Path::new("/usr/bin/defradb")), None);
    }
}
