#!/usr/bin/env bash
# Checks the checked-in HTTP OpenAPI document is the one generated from the
# route table and Go snapshot. The generated file is compared in a temporary
# directory so a failed check leaves the worktree untouched.
set -euo pipefail

root=$(git rev-parse --show-toplevel)
artifact="$root/crates/surfaces/http/src/handlers/openapi.rs.json"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo run --quiet --manifest-path "$root/Cargo.toml" \
    -p defra-http --bin generate-openapi -- "$work/openapi.rs.json"

if ! diff -u --label "$artifact" --label "generated OpenAPI document" \
    "$artifact" "$work/openapi.rs.json"; then
    echo "the checked-in OpenAPI document is stale; run 'just build-openapi'" >&2
    exit 1
fi

echo "the checked-in OpenAPI document matches the generator"
