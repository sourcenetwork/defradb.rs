# done-c3933m — finish the main merge on feat/3933-user-cutters

## Conflict hunks (union of both sides)

1. `crates/database/db/src/chunk/mod.rs:16-20` — kept `mod cutters;` and kept `#[cfg(feature = "p2p")]` directly above `pub(crate) mod follow;`.
2. `crates/engine/query/src/sdl_parse/directives.rs:73-78` — `"chunk" => &["maxChars", "overlap", "cutter", "cutterVersion"],` plus main's `"pieces" => &["min", "avg", "max"],`.
3. `crates/foundation/defra-core/src/block.rs:22-28` — re-export list union: `PieceSettingsDelta` added, `DEFAULT_CUTTER_VERSION` kept, sorted.
4. `crates/foundation/defra-core/src/lib.rs:48-65` — re-export union: `is_default_cutter_version`, `PieceSettingsDelta`, `DEFAULT_CUTTER_VERSION` all kept, sorted.
5. `crates/foundation/defra-core/src/ipld/from_ipld.rs:11-19` — import union: `PieceSettingsDelta`, `DEFAULT_CUTTER_VERSION` both kept, sorted.

Marker check: `grep -rn '^<<<<<<<\|^>>>>>>>' crates tools proofs reqs` prints nothing (exit 1).

## Extra compile fixes

- `crates/engine/query/src/plan/chunk_similarity/target.rs:208-215` — test-only `schema::ChunkedField` literal (introduced by main) was missing the branch's `cutter_version` and `cutter_hash`; added `cutter_version: defra_core::DEFAULT_CUTTER_VERSION, cutter_hash: None,`.
- No other compile errors: full `cargo check --profile super-dev --all --all-targets` finished clean.

## Checks

Remote VM was refused: `remote_run` returned `refused: remote VMs are on hold (host storage problem): CubeSandbox host can't create VMs again since 2026-12-23 02:22 CET (auto-hold: 2 provision failures in a row). Work locally in bash for now.` — ran locally with `CARGO_BUILD_JOBS=4`, one cargo at a time.

- `grep -rn '^<<<<<<<\|^>>>>>>>' crates tools proofs reqs` → no output (PASS)
- `cargo check --profile super-dev --all --all-targets` → Finished, no errors/warnings (PASS)
- `cargo clippy --profile super-dev --all --all-targets -- -D warnings` → Finished in 10m 09s, no errors (PASS)
- `cargo fmt --all -- --check` → no output (PASS)
- `cargo nextest run --cargo-profile super-dev -p chunk-split -p lens -p defra-core` → 439 passed, 1 skipped (PASS)
- `cargo nextest run --cargo-profile super-dev -p query -E 'test(/chunk|sdl/)'` → 337 passed, 1024 skipped (PASS)

Socket-binding tests (db chunk, testo) not run, as instructed.
