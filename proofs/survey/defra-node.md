# Survey: `crates/entry-points/defra-node/`

## Purpose
Reusable **embedded DefraDB node builder**. Wraps the library crates (`db`, `query`,
`p2p`, `acp`, `events`, `defra-http`, `db-merge`, `storage`) behind a `NodeBuilder` /
`Node` API so downstream binaries embed a node without duplicating wiring.
Responsibilities: construct the store + DB + query executor, optionally start the HTTP
server and the pinc P2P peer (`setup_pinc` in `pinc_runtime.rs`), and spawn background tasks. Plus crate-local search
helpers (`dense_search`, `coding_search`, `search_chunks`) that just shape GraphQL
requests, ACP config plumbing (`node_acp`), and a large benchmark harness
(`benchmark_*`, ~4.2k lines) that is test/bench-only.

## State machines
- **P2P lifecycle** (`ShutdownHandle` in `managed_p2p.rs`, over the adapter's
  `PincPeerShutdown::shutdown`): stops the retry loop, then the coordinator, the
  transport, the peer's tasks and the endpoint, then drains the peer's scope of the
  network edge. This is task-teardown ordering, not a protocol state machine.
- **Replicator retry loop** (`spawn_retry_loop` / `run_retry_pass` in
  `defra-p2p-adapter`, started by `PincPeer::start`; `pinc_runtime.rs` also hands
  `run_retry_pass` to the managed system for on-demand passes): reads
  `storage::stores::RetryInfo` backoff and re-pushes through the transport doc pusher,
  flipping the persisted replicator status. The replicator
  backfill/live/resume/backoff state machine itself lives in `p2p`/`storage`/the
  adapter, not here.
- **Document ACP selection** (`node_acp.rs`): a two-arm match (Local vs Vera);
  no transitions.
All emergent protocol behavior (replication, convergence, ACP gating, KMS, integrity)
is delegated to other crates and modeled by their own slices.

## Candidates

| Name | Kind | Property | Already-modeled | Priority |
|------|------|----------|-----------------|----------|
| (none — builder/wiring) | none | — | — | — |

The behaviors one might be tempted to model here are all owned and already covered
elsewhere: replicator lifecycle/backoff (existing **replicator** slice), filtered
replication & convergence (**B3** / **convergence**), ACP gating on commits
(**commits** / **acp**), KMS, integrity. `defra-node` only instantiates and sequences
these; it adds no new invariant.

## Verdict
**Plumbing — not model-worthy.** This is the embedded-node assembly crate: builder
wiring, task lifecycle/shutdown ordering, search-request shaping, and a benchmark
harness. The retry loop and P2P lifecycle are glue over already-modeled components;
integration tests (`tests/`, `p2p_tests.rs`, the testo `net`/`backup`/`acp` suites)
cover the wiring. No TLA+ or Lean candidates.
