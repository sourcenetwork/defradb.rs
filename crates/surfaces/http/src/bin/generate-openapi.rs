use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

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

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), GenerateOpenApiError> {
    let output = match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => PathBuf::from(DEFAULT_OUTPUT),
        [output] => PathBuf::from(output),
        _ => return Err(GenerateOpenApiError::Usage),
    };
    // Written beside the destination and renamed over it, so a failed write
    // leaves the current artifact as it was.
    let mut partial = output.clone().into_os_string();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let written = fs::write(&partial, defra_http::openapi::render())
        .and_then(|()| fs::rename(&partial, &output));
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written.map_err(|source| GenerateOpenApiError::Write {
        path: output,
        source,
    })
}
