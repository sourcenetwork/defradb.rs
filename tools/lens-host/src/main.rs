use std::io::{Error as IoError, ErrorKind, Read};
use std::path::PathBuf;

use lens::{LensConfig, LensModule, TransformStore, WasmSandboxConfig, WasmTransformStore};

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] IoError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Lens(#[from] lens::Error),
}

type Result<T> = std::result::Result<T, Error>;

// Reject misspelled module lists only at this standalone input boundary.
// The shared LensConfig remains forward-compatible with stored configurations.
#[derive(serde::Deserialize)]
#[serde(remote = "LensConfig", deny_unknown_fields)]
struct HostConfig {
    #[serde(
        rename = "SourceCollectionVersionID",
        alias = "SourceSchemaVersionID",
        default
    )]
    source_collection_version_id: String,
    #[serde(
        rename = "DestinationCollectionVersionID",
        alias = "DestinationSchemaVersionID",
        default
    )]
    destination_collection_version_id: String,
    #[serde(rename = "Lenses", alias = "Lens", alias = "lenses", default)]
    lenses: Vec<LensModule>,
}

#[nuclei::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let config_path = config_path()?;
    let config_bytes = nuclei::fs::read(config_path).await?;
    let mut json = serde_json::Deserializer::from_slice(&config_bytes);
    let config = HostConfig::deserialize(&mut json)?;
    json.end()?;

    let input = read_stdin_json_array().await?;
    validate_input_values(&input)?;

    if config.lenses.is_empty() {
        write_json_array(input)?;
        return Ok(());
    }

    let store = WasmTransformStore::with_sandbox(Some(WasmSandboxConfig::restrictive()))?;
    let transform_id = store.add(config).await?;
    let output = store.transform_json(&transform_id, input).await?;

    write_json_array(output)?;
    Ok(())
}

fn config_path() -> Result<PathBuf> {
    let mut args = std::env::args_os();
    let _program = args.next();
    let path = args.next().ok_or_else(|| {
        IoError::new(ErrorKind::InvalidInput, "missing lens config path argument")
    })?;

    Ok(path.into())
}

async fn read_stdin_json_array() -> Result<Vec<serde_json::Value>> {
    let input_bytes = nuclei::spawn_blocking(|| {
        let mut bytes = Vec::new();
        std::io::stdin()
            .lock()
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    })
    .await?;

    match serde_json::from_slice::<serde_json::Value>(&input_bytes)? {
        serde_json::Value::Array(values) => Ok(values),
        _ => Err(IoError::new(ErrorKind::InvalidInput, "stdin must be a JSON array").into()),
    }
}

fn validate_input_values(values: &[serde_json::Value]) -> Result<()> {
    for value in values {
        if !matches!(
            value,
            serde_json::Value::Object(_) | serde_json::Value::Null
        ) {
            return Err(IoError::new(
                ErrorKind::InvalidInput,
                "input array elements must be JSON objects",
            )
            .into());
        }
    }
    Ok(())
}

fn write_json_array(output: Vec<serde_json::Value>) -> Result<()> {
    let stdout = std::io::stdout();
    serde_json::to_writer(stdout.lock(), &output)?;
    Ok(())
}
