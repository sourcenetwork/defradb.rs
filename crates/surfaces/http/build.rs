use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Go's OpenAPI snapshot at the compatibility baseline.
///
/// Checked against `defra_version::GO_COMPAT_COMMIT` by
/// `.github/scripts/check-openapi-snapshot.sh`.
const OPENAPI_GO_SNAPSHOT: &str = "openapi-go-e152b5cab.json";
const OPENAPI_RS_ARTIFACT: &str = "openapi.rs.json";
const ZSTD_LEVEL: i32 = 19;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_SERVER").is_none() {
        return;
    }

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let handlers_dir = manifest_dir.join("src/handlers");

    compress(
        &handlers_dir.join(OPENAPI_GO_SNAPSHOT),
        &out_dir.join("openapi-go.json.zst"),
    );
    compress(
        &handlers_dir.join(OPENAPI_RS_ARTIFACT),
        &out_dir.join("openapi.rs.json.zst"),
    );
}

fn compress(input: &Path, output: &Path) {
    println!("cargo:rerun-if-changed={}", input.display());
    let raw = fs::read(input).unwrap_or_else(|err| {
        panic!("failed to read {}: {err}", input.display());
    });
    let compressed = zstd::bulk::compress(&raw, ZSTD_LEVEL).unwrap_or_else(|err| {
        panic!("failed to compress {}: {err}", input.display());
    });
    fs::write(output, compressed).unwrap_or_else(|err| {
        panic!("failed to write {}: {err}", output.display());
    });
}
