# Survey: node assembly in `crates/entry-points/defra-node/`

## Purpose
Node-assembly / wiring layer. `assemble` composes an `Node` from
components owned by other crates: transport (pinc), `SyncCoordinator`,
merge handler, document-ACP + NAC, KMS transport, SE query transport, and the
replicator-retry loops. The crate is the embedded-node equivalent of the CLI's
`P2PSetup` — it owns no protocol, only the graph of `Arc<dyn Trait>` objects and
the spawn/shutdown lifecycle.

## State machines
- **Node lifecycle / shutdown ordering** (`managed_p2p.rs` `ShutdownHandle`, over the
  adapter's `PincPeerShutdown::shutdown`): retry loop -> coordinator shutdown ->
  transport shutdown -> the peer's tasks -> failure recorder -> endpoint, then the
  peer's scope of the network edge is drained. Plain teardown; no concurrency invariant
  beyond ordering.
- **Replicator retry pass** (`run_retry_pass` in `defra-p2p-adapter`, wired in
  `pinc_runtime.rs`): per-peer `Active`/`Inactive` status + `RetryInfo` backoff
  `bump`/`is_due`, driven by a 2s ticker (`spawn_retry_loop`) and an on-demand FFI
  trigger. This is orchestration of state owned by `defra-p2p-adapter`
  (`set_persisted_replicator_status`) and `storage` (`RetryInfo`).
- **Event fan-out** (`spawn_event_handler` in the adapter's `pinc_peer/events.rs`):
  routes `TransportEvent`s, publishing peer lifecycle to the event bus and serving SE
  query and management traffic, else dispatches to the coordinator through its event
  dispatcher. Pure dispatch.
- **Recovery** (`crates/surfaces/p2p-adapter/src/restore.rs`): on boot, re-subscribe restored replicators/docs
  from the peerstore. Idempotent replay of persisted state.

## Candidates
| name | kind | property | already-modeled | priority |
|------|------|----------|-----------------|----------|
| Replicator retry/resume | TLA+ | dropped doc eventually re-pushed on reconnect; no permanent loss | yes — `Replicator.tla` (`INV_NoLoss`, resumable) + `Convergence` restart/resume | n/a |
| SE-artifact + retry convergence | TLA+ | re-push of doc block + SE artifact converges visible set | yes — convergence / commits / claim slices | n/a |
| Retry-status soundness | TLA+ | `Active`/`Inactive` tracks actual push success | covered indirectly by Replicator lifecycle; logic lives in adapter | low |

## Verdict
**Plumbing — not model-worthy.** Every behavior with proof-grade depth here
(replication delivery, convergence/resume, KMS distribution, ACP-on-commits dual
path, management auth, block integrity, CRDT merge laws) is delegated to crates
already covered by existing TLA+/Lean slices (Replicator, Convergence, Kms, Commits,
Auth, Integrity, Acp, CRDT-laws). The crate's own contribution is `Arc`-graph wiring,
teardown ordering, and idempotent recovery replay — covered by integration tests
(`tests/shutdown.rs`, `se_owner.rs`, and the testo `query::bm25` scenarios). No new model.
