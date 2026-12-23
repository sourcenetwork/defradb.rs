# done-c2208m

Merge of `origin/main` into `feat/2208-skip-pending-similarity` in `/Users/islam/dev/sourcenetwork/defradb.rs-2208`.
All 34 conflict hunks were resolved by the previous run; this run verified them and ran every check.
No conflict markers remain (`grep -rln '^<<<<<<<\|^>>>>>>>' crates tools proofs reqs` prints nothing).

## Per file (16 conflicted files)

- `crates/database/db/src/database/mod.rs` — main wins + branch feature re-applied (include_pending plumbing for vector search).
- `crates/database/db/src/index/vector/engine/ann.rs` — main wins (erased vector store/R-W generics, #4583), branch `include_pending: bool` parameter re-applied (`ann.rs:176`).
- `crates/database/db/src/index/vector/engine/diskann/graph.rs` — main wins (CodesOnly #4328 + merge rounds #4371); branch `include_pending` kept through `search_graph` / depth selection / pending admission (`graph.rs:412,446,493`).
- `crates/database/db/src/index/vector/engine/diskann/mod.rs` — union: main's resident-code cache and rerank, branch's `include_pending` passed to graph search and "left out" flag (`mod.rs:386,398,400`).
- `crates/database/db/src/index/vector/index.rs` — union: main's engine search / rerank / codes, branch's pending-list skip and `!include_pending` left-out reporting (`index.rs:267,287,291,312`).
- `crates/database/db/src/index/vector/rebuild_task.rs` — main wins (build/rebuild structure unchanged by the branch).
- `crates/engine/query/src/plan/scan.rs` — union: main's route widening, accepted-row page and fallback; branch's graph-only first-k cap (`scan.rs:281`) and `route.include_pending` (`scan.rs:298`).
- `crates/engine/query/src/planner/vector_routing.rs` — main wins (AcceptedRows, NotRouted, metric-defined index selection); branch `includePending` in route, `keeps_pending_writes`, and `refuse_unrouted_graph_only` re-applied on top.
- `crates/engine/query/src/runner/executor.rs` — main wins (unchanged by the branch's feature).
- `crates/entry-points/defra-node/src/assemble.rs` — main wins (node assembly / merge rounds).
- `crates/entry-points/defra-node/src/config.rs` — main wins.
- `crates/entry-points/defra-node/src/node_builder.rs` — main wins.
- `crates/surfaces/http/src/handlers/graphql/query.rs` — main wins.
- `proofs/lean/README.md` — union of both sides' entries (GraphOnlySimilarity row + axiom list and DiskAnnCodesOnly row + axiom list both present, lines 53-54 and 220-233).
- `tools/integration-test/src/actions/node/new.rs` — main wins.
- `tools/integration-test/src/nodes.rs` — main wins.

## Child-gate decision

`crates/engine/query/src/planner/joins/child_plan.rs:256-258` keeps
`!target_collection.reads_are_gated() && !self.app_gates_reads(&target_collection)`, matching main's
`join_many.rs:205-206` and `join_one.rs:383-384`. An app `ReadValidator` still blocks child routing, so
`refuse_unrouted_graph_only` refuses a child graph-only query under one. The unit test
`a_child_under_an_app_read_validator_is_refused` in `crates/engine/query/src/planner/chunk_similarity_tests.rs`
stays a refusal test (not renamed; passed in the query test run).

## Extra compile fixes

None needed; the merged tree compiled cleanly (clippy exit 0).

## Checks (all local: remote VM refused every cargo call, see below)

- `grep -rln '^<<<<<<<\|^>>>>>>>' crates tools proofs reqs` — no output (exit 1 as expected).
- `cargo clippy --profile super-dev --all --all-targets -- -D warnings` — PASS (Finished in 15m38s, EXIT=0).
- `cargo fmt --all -- --check` — PASS (FMT_OK).
- `cargo nextest run --cargo-profile super-dev -p query -E 'test(/similarity|graph_only|explain|child|vector/)'` — 222 passed, 0 failed, 1151 skipped.
- `cargo nextest run --cargo-profile super-dev -p db -E 'test(/vector|diskann/)'` — 320 passed, 2 failed, 2585 skipped. Both failures are sandbox socket-permission failures (`Os { code: 1, kind: PermissionDenied, message: "Operation not permitted" }` at `crates/database/db/tests/common/http.rs:51`, binding the test HTTP server); the orchestrator should run these two:
  - `db::chunk embedding::a_bad_article_after_one_that_waits_for_its_vectors_fails_with_its_own_error`
  - `db::chunk embedding::a_create_of_several_articles_fetches_every_chunk_vector_before_its_first_attempt`
- `cd proofs/lean && lake build -R` (and plain `lake build`) — PASS (`Build completed successfully.`, EXIT=0).

All local cargos ran with `CARGO_BUILD_JOBS=4`, one at a time, `--cargo-profile super-dev`.

## Remote VM failure

`cargo_remote` / `remote_run` could not be used:
- Repeated `refused: a remote run is already active for this worktree; wait for it` (stale lock from the earlier run; waited several minutes, unchanged).
- `remote_reset` failed at ~15:15Z: `sorcery: delete retained sandbox cf52e3de6784442e8c9c37c8fbaabbb5: HTTP transport error: error sending request for url (https://e2b-api.infra.source.inc/sandboxes/cf52e3de6784442e8c9c37c8fbaabbb5): operation timed out`.
- `cargo_remote` failed twice at ~15:15Z and ~16:17Z: `exit_code: 1 sorcery: resume worktree sandbox (use cargo sorcery reset to start over): E2B API error (HTTP 503): could not confirm the idle window for sandbox cf52e3de6784442e8c9c37c8fbaabbb5; retry connect`.
Fell back to local builds as instructed.

## Open questions / risks

- The two db::chunk embedding tests must be run by the orchestrator outside the sandbox.
- Remote VM sandbox `cf52e3de6784442e8c9c37c8fbaabbb5` for this worktree may still be paused/leaked and its lock stale.
- The merge is still uncommitted (git untouched per instructions); `MERGE_HEAD` is present in the worktree gitdir.
