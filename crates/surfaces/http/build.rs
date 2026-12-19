use std::env;
use std::fs;
use std::path::PathBuf;

const COMPRESSION_LEVEL: i32 = 19;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    compress(
        "src/handlers/openapi-go-e152b5cab.json",
        "openapi-go.json.zst",
    );
    compress("src/handlers/openapi.rs.json", "openapi-rs.json.zst");
}

fn compress(source: &str, artifact: &str) {
    println!("cargo:rerun-if-changed={source}");
    let input = fs::read(source)
        .unwrap_or_else(|error| panic!("failed to read OpenAPI source {source}: {error}"));
    let document: serde_json::Value = serde_json::from_slice(&input)
        .unwrap_or_else(|error| panic!("failed to parse OpenAPI source {source}: {error}"));
    let minified = serde_json::to_vec(&document)
        .unwrap_or_else(|error| panic!("failed to minify OpenAPI source {source}: {error}"));
    let compressed = zstd::bulk::compress(&minified, COMPRESSION_LEVEL)
        .unwrap_or_else(|error| panic!("failed to compress OpenAPI source {source}: {error}"));

    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join(artifact);
    fs::write(&output, compressed)
        .unwrap_or_else(|error| panic!("failed to write {}: {error}", output.display()));
}
