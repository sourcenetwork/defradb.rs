# Survey: `crates/surfaces/p2p-adapter` (defra-p2p-adapter)

## Purpose
Owns the P2P operation surface every edge calls (`P2POperations` and `peer`, `src/operations.rs` and `src/peer.rs`) and implements it
(get/connect peers, add/remove replicators, collections, documents, republish, sync)
by delegating to the `p2p`, `db`, `db-merge`, and `blockstore` crates. Its one impl is
`PincP2PAdapter` (`src/pinc.rs`) over the pinc transport, which `PincPeer` (`src/pinc_peer/`)
starts, wires and shuts down; plus the `TransportVersionSyncer` / `TransportDocPusher`
trait shims, the replicator retry loop (`src/retry.rs`) and replicator-status persistence
helpers.

## Responsibilities
- Translate HTTP P2P requests into `p2p` handle calls + DB persistence.
- Persist/load replicator + p2p-document/collection lists via `storage::Peerstore`.
- Sign DocSync requests, push existing docs, sync lens versions / branchable commits.
- `ReplicatorPushOptionsState`: an `Arc<RwLock<>>` snapshot of SE keys.

## State machines
- **No adapter-local protocol state machine.** All real protocols live downstream:
  replicator status transitions in `p2p::ReplicatorInfo::set_status_if_changed_now`
  (modeled by Replicator slice); DAG fetch / convergence in `p2p::sync` + `db-merge`
  (Convergence / DagReplication); ACP gating in `acp`/`db` (Acp / Commits); signing in
  `p2p::signing` (Auth / Integrity).
- The only emergent logic is the `sync_documents` completion loop
  (`src/doc_sync/sync.rs`): read `MergeComplete` reports off the event bus into the set
  of asked documents seen merged, bounded by a 3s idle timeout per round over <=3 rounds
  and the caller's overall deadline. This is **advisory** (returns `Ok` on timeout, or a
  timeout error when a peer never answered and nothing asked for merged, since pinc's
  send confirms a reply); it does not define convergence, which the
  Convergence/DagReplication slices already prove. The completion rule itself is
  modeled by `DocSyncCompletion.tla`.

## Candidates

| name | kind | property | already-modeled | priority |
|------|------|----------|-----------------|----------|
| (none) | — | — | — | — |

Everything correctness-critical is delegated and already covered by an existing slice:
Replicator (status lifecycle), Convergence + DagReplication/MC_S* (filtered replication,
eventual merge), Auth + Integrity (request signing/verification), Acp + Commits (access
gating). The adapter adds no new invariant.

## Verdict
**Plumbing — not model-worthy.** Pure HTTP↔p2p/db glue: argument validation, persistence
delegation, trait dispatch, and one best-effort advisory sync loop. Unit tests, the
`tests/pinc_peer.rs` suite and the testo `net` suite exercise the wiring; the protocols
it drives are proven in the existing TLA+/Lean slices. No candidates.
