use std::env;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};

const DEFAULT_OUTPUT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/handlers/openapi.rs.json");

#[derive(Debug, thiserror::Error)]
enum GenerateOpenApiError {
    #[error("usage: generate-openapi [OUTPUT]")]
    Usage,
    #[error("failed to write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

type Result<T, E = GenerateOpenApiError> = std::result::Result<T, E>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let output = match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => PathBuf::from(DEFAULT_OUTPUT),
        [output] => PathBuf::from(output),
        _ => return Err(GenerateOpenApiError::Usage),
    };
    write_atomically(&output, defra_http::openapi::render().as_bytes()).map_err(|source| {
        GenerateOpenApiError::Write {
            path: output,
            source,
        }
    })
}

/// Write `bytes` to `output` through a staging file this invocation owns,
/// renamed over the destination once the write is complete. A failed write
/// leaves the current artifact as it was, and two runs writing the same
/// destination never share a staging file.
fn write_atomically(output: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut staging = staging_path(output);
    let mut file = loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
        {
            Ok(file) => break file,
            // Another invocation holds the name, or a crash left it behind:
            // take the next one rather than writing into theirs.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                staging = staging_path(output);
            }
            Err(error) => return Err(error),
        }
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let written = written.and_then(|()| fs::rename(&staging, output));
    if written.is_err() {
        let _ = fs::remove_file(&staging);
    }
    written
}

/// A staging path beside `output` that no other invocation holds, made
/// exclusive with `create_new` so a taken name is retried rather than reused.
fn staging_path(output: &Path) -> PathBuf {
    static ATTEMPT: AtomicU64 = AtomicU64::new(0);
    let attempt = ATTEMPT.fetch_add(1, Ordering::Relaxed);
    let mut name = output.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{attempt}.partial", std::process::id()));
    output.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of this test's own, removed with its files.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = env::temp_dir().join(format!(
                "generate-openapi-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The destination holds the new bytes and no staging file is left behind.
    #[test]
    fn the_artifact_is_published_without_a_staging_file() {
        let scratch = Scratch::new();
        let output = scratch.0.join("report.json");

        write_atomically(&output, b"first").unwrap();
        write_atomically(&output, b"second").unwrap();

        assert_eq!(fs::read(&output).unwrap(), b"second");
        let left: Vec<_> = fs::read_dir(&scratch.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("report.json")]);
    }

    /// A staging path is exclusive: the second run for one destination takes
    /// a different file, so the first run's bytes cannot be published by it.
    #[test]
    fn two_runs_for_one_destination_do_not_share_a_staging_file() {
        let scratch = Scratch::new();
        let output = scratch.0.join("report.json");

        let first = staging_path(&output);
        let second = staging_path(&output);
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(scratch.0.as_path()));
    }
}
