# Formal methods for defradb.rs

Machine-checked models of defradb.rs's correctness-critical protocols. Two tools,
split by the kind of obligation each is good at:

| Dir | Tool | Proves | Entry |
|---|---|---|---|
| [`tla/`](tla/) | TLA+ / TLC | **temporal / distributed / concurrent** properties — convergence, "eventually merges", safety under adversarial interleavings | [`tla/README.md`](tla/README.md) |
| [`lean/`](lean/) | Lean 4 | **functional / algebraic** properties — CRDT merge laws (commutativity, associativity, idempotence), order-independence | [`lean/README.md`](lean/README.md) |

**Guarantees.** What each change-observing surface promises a consumer (delivery class, order, restart, resubscription, gap detection, and the supported subscribe-then-read-the-journal pattern) is the delivery contract in [`docs/book/src/events/index.md`](../docs/book/src/events/index.md#delivery-contract), each answer cited to a test or to an invariant of the families "Receipt-ordered event dispatch" and "Change delivery" below. Weakening any of it is a breaking change.

Some results need both. **DAG convergence = (TLA+: every node receives every delta
under eventual connectivity) × (Lean: applying deltas in any order yields the same
state).** Neither half alone is convergence.

## Coverage map

Status of the effort across the 40-crate surface, from the per-crate survey in
[`survey/`](survey/) (full index, incl. out-of-scope rationale, in
[`survey/INDEX.md`](survey/INDEX.md)). Of 34 crates, **12 are model-worthy**; the other 22
are plumbing covered by integration tests / Go-FFI parity / unit tests. The point of this
section is the **diff**: what is proven vs. the accepted gap.

### Modeled families

Each modeled family has one file in [`src/registry/`](src/registry/) naming the crates its
models cover; read that directory for the current inventory, or print the table on
demand with `cargo run --profile super-dev -p conformance --example families`.

### Backlog — current retry-era gaps
This inventory includes legacy models and does not mean every current mechanism is
proven. Engine OCC remains an implementation boundary. `HeadSet.tla` models derived head
keys and scan/write conflicts, not collection-version validation. Remote ACP/Vera checks,
dynamic KMS policy/scope changes, cold
read-time decryption, and complete attempt-level preparation coverage also remain audit
gaps. The new retry input and peer marker models cover only their stated protocol
abstractions. Reconcile these surfaces against the survey before making completeness claims.

### Deferred — Lean-lemma appendix (13 low)
Low-risk hardening lemmas parked for later: index-extraction determinism, cartesian-product
laws, LWW tie-break total order, storage encode round-trip, EncryptedStore key-binding,
capability rate-limiter fairness, Merkle batch-root determinism, DocID parse round-trip,
token clock-skew validity, DID-derivation determinism, schema update-immutability,
single-active-version invariant, blockstore cache↔storage coherence. (Full rows: `survey/INDEX.md` §2.)

### Out of scope — 28 crates
Plumbing/glue with no novel modelable invariant; one-line rationale per crate in
`survey/INDEX.md` §3 (cli, ffi, wasm, http-transport, storage-encoding-glue, …).

## Build / run everything

Prereqs: **Java 11+** (TLC) and **Lean via elan** (`lean-toolchain` pins the version).

```bash
# everything — TLA+ red/green oracle + Lean build, single exit code:
proofs/verify-all.sh

# or each half on its own:
cd proofs/tla && ./run-all.sh   # all TLA+ models (red+green oracle, non-zero on any mismatch)
cd proofs/lean && lake build -R # all Lean proofs (builds clean, zero `sorry`)
                               # a new top-level `.lean` file is built with no
                               # lakefile edit; `-R` makes Lake list the
                               # directory again
```

`proofs/tla/tools/tla2tools.jar` is git-ignored; the wrapper re-downloads it if missing.
It pins the stable TLC 1.7.4 release by SHA-256. The upstream 1.8.0 asset is a
rolling pre-release and is intentionally not used for a reproducible gate.

## Conformance — binding the models to the real binary

The models prove properties of *abstractions*. The `conformance` crate (rooted
here in `proofs/`, alongside `tla/` and `lean/`) keeps them honest against the
shipped code, on two axes matching the two tools:

| Axis | What it checks | Needs a binary? | Entry |
|---|---|---|---|
| **Lean (auto)** | `lean/Conformance.lean` emits a JSON contract (vocabularies derived from the Lean models); the live Rust types are asserted to still match — anti-drift | no | `tests/lean_conformance.rs` |
| **TLA (behavioral)** | each family's invariant is driven against the **running DefraDB binary** via the backbone `defra-harness` | yes | `tests/tla_conformance.rs` |

[`src/registry.rs`](src/registry.rs) is the spine: every *Modeled* family maps
to its family file under [`src/registry/`](src/registry) — its headline invariant,
source anchor, the model that proves it, and its binding tier
(`Behavioral` / `Contract` / `Boundary`). `Boundary` marks what is
*assumed*, never asserted (crypto, eventual connectivity, bounded-N, foreign
substrate) — so a green run never reads as "this was proven against the
artifact." The modeled families are the registry's families, so adding a model
is one entry in its family file; a new family file names the crates its models
cover in `CRATES`, and `build.rs` picks it up with no other edit.
`matrix::every_family_names_its_crates` names any family that lands without
its crates. `anchor::every_registry_anchor_resolves` resolves each
anchor's files and symbols against the tree, so a rename that moves modeled code
fails until its anchor follows it. A `Contract` or `Behavioral` row names the
tests that bind it in `bound_by`, and `matrix::every_bound_tier_names_its_tests`
fails when one names none or names a test that is not declared.

[`src/constants.rs`](src/constants.rs) states once each P2P constant the models
depend on: the Rust constant that sets it, and the model constants that restate
it exactly or check a scaled-down instance of it.
`constants::every_constant_agrees` fails when the code, a restating model or the
table disagree.

### Realized status — all 22 families bound

**19 behavioral tests** (driven against fresh `target/debug/defradb`, each break-tested
for non-vacuity), **2 Lean-axis contract bindings**, **8 honest Boundaries** (one,
Transaction & merge-queue concurrency, is now both — a Behavioral no-loss/no-double-apply
storm leg plus a Boundary internal-serialization leg). One
of these (`partition::convergence_concurrent_same_doc_writes_merge`) found a real
Rust-specific CRDT convergence bug — divergent materialization on identical DAGs
after a restart — which is now **fixed** in `crates/database/db/src/merge/merge_handler/field_state.rs`
(`reseed_from_document` re-seeds the datastore LWW from the authoritative
headstore); go↔go vs rust↔rust parity (`parity.rs`) localized it to Rust.

| Family | Binding | Where |
|---|---|---|
| B3 filtered replication | Behavioral | `replication.rs` |
| DAG convergence | Boundary | `replication.rs` (live-forward under a configured replicator) + `partition.rs` (converges after an explicit replicator re-set; concurrent same-doc merge — the bug it found+fixed). Head rediscovery is embedder-owned |
| Replicator lifecycle | Behavioral | `replicator_lifecycle.rs` (backfill no-loss + resume across node restart) |
| Sync ownership transfer | Boundary + external integration | deterministic full-DAG/head-hint A/B fence; `p2p_admission_restart`; `p2p_backlog` (outbound push backlog with a SIGSTOPped replicator); marker migration/storage tests; mixed Go/Rust PushLog fixture. These run in repository CI, not this conformance binary's `tests/behavioral/` harness. |
| ACP soundness + revocation + commits | Behavioral + Contract | `acp.rs`; `RelationExpression` vocab |
| Storage transaction validation | Behavioral | `ssi.rs` (real `409 Conflict` on write-skew) |
| Client transaction isolation | Behavioral + Contract + Boundary | `unique_isolation.rs` (explicit, autocommit and no-index races on the conformance binary, `target/debug/defradb` unless `DEFRA_CONFORMANCE_BINARY` names another); testo `txn::unique_isolation` and `index::unique_refusal_code` (in-process and Rust HTTP clients, not that binary) and `db` `write::conflict_reasons` races; `UniqueRefusal` vocab; regolith's validation of the entry read stays Boundary ([guarantees](../docs/book/src/txn/guarantees.md)) |
| Transaction collection cache | Boundary | `CollectionCacheLayers.lean`; `crates/database/db/tests/collection/cache.rs` |
| Management-channel auth (NAC gate) | Behavioral | `nac.rs` |
| NAC lifecycle priv-escalation | Behavioral | `nac_lifecycle.rs` |
| Transaction & merge-queue concurrency | Behavioral + Boundary | `partition::{convergence_concurrent_pncounter_signed_deltas_sum,convergence_restart_pncounter_signed_deltas_sum,convergence_concurrent_pncounter_same_doc_merge_storm}` (PNCounter exact signed sum across live, restart, and storm); `partition::convergence_concurrent_same_doc_merge_storm` (no-loss/no-double-apply exact-sum oracle); `partition::{convergence_concurrent_mixed_lww_and_counter_fields_merge,convergence_restart_mixed_lww_and_counter_fields_merge,convergence_mixed_lww_and_counter_3node_full_mesh}` (mixed Counter×LWW exact-state); `MC_MixedFieldMaterialization_{Red_WholeDoc,Green}`; engine OCC and the txn-registry sweep stay Boundary |
| Document materialization status convergence | Behavioral | `partition::convergence_delete_update_race_preserves_tombstone`; `MC_DocumentMaterialization_{Red_Overwrite,Green}`; `DefraConvergence.DocumentMaterialization` |
| Deferred-ACP overlay | Behavioral | `deferred_acp.rs` (txn-local gating) |
| CID determinism | Behavioral | `cid.rs` |
| Index-maintenance | Behavioral | `index.rs` (single-node create/update/delete + indexed LWW restart/merge reconciliation); `MC_IndexReconciliation_{Red_SaveOnly,Green}` |
| KMS key distribution | Behavioral | `kms.rs` (node0 denies the DEK to unauthorized node1) |
| Encrypted LWW restart/replay | Behavioral + Boundary | `partition::convergence_encrypted_lww_restart_merge` binds the decrypted LWW winner after a restart-induced partition; filtered replication binds encrypted-field preservation. Durable acknowledgement-backed retry through a receiver restart remains Boundary; `MC_EncryptedLwwReplay_{Green,Red_*}`; reuses `PriorityReconcile.lwwCM` |
| CRDT merge laws | Contract | `MergeResult` vocab; `DefraConvergence.MixedField` product proof; `MixedFieldMaterialization.tla` |
| Multi-instance claim | Boundary | gents substrate, not this binary |
| Block integrity / signatures | Boundary | needs adversarial peer; Rust verify mandatory |
| P2P capability replay gate | Boundary | P2P-wire internal |
| JWT issuer / algorithm binding | Boundary | DID-binding via `acp.rs`; forge unreachable via CLI |
| Order-preserving key encoding | Boundary | ordered query may sort in memory; consts `pub(crate)` |
| vera.rs actor spelling | Boundary | over an abstract key of a secp256k1 or P-256 curve; that distinct keys have distinct spellings is the `did:key` encoding's injectivity, and which spellings vera.rs takes is vera.rs's property; unit tests in `crates/engine/vera-delegation/src/did_spelling.rs`, live case `actor_spelling`, in-process node test `crates/engine/vera-embedded/tests/actor_keys.rs` |
| vera.rs delegation signing | Boundary | over what the tests observe of a signature, per key kind (ECDSA or Ed25519); that ECDSA and Ed25519 verification are sound is assumed; unit tests in `crates/engine/vera-delegation/src/signer/tests.rs`, `crates/engine/vera-delegation/src/signer/key_type_tests.rs` and `crates/engine/vera/src/vera_rs/provider/signer_tests.rs`, tokens checked by vera.rs's verifier in `crates/engine/vera-delegation/src/bearer/key_types.rs` and `crates/engine/vera/src/vera_rs/bearer/key_types.rs`, token bytes pinned in `crates/engine/vera-delegation/src/bearer/pinned.rs` |
| vera.rs delegation window | Boundary | over the three times a delegation names and the block time, in whole seconds; that the node's clock stays near the provider's is the light client's freshness bound; unit tests in `crates/engine/vera/src/vera_rs/bearer/request.rs`, `crates/engine/vera/src/vera_rs/bearer.rs` and `crates/engine/vera-delegation/src/bearer/request.rs`, the refusal's wording in `crates/engine/acp/src/delegation_window.rs`, embedded node tests in `crates/entry-points/defra-node/tests/embedded_vera/clock_skew.rs` |
| vera.rs embedded transport | Boundary | over the outcome of a call and the moment its answer comes; that the node's method table answers as its network server does is vera.rs's property; unit tests in `crates/engine/vera-embedded/src`, in-process node tests in `crates/engine/vera-embedded/tests/embedded_node.rs` |
| vera.rs deployment terms | Boundary | over the heights of the journaled confirmations and a takeover's cut, and over the report an embedder receives once per checked term, with the place each replay holds in it (`VeraTakeoverReport`); that a confirmation's height never goes down with its sequence is the worker's one request at a time; unit tests in `crates/engine/vera/src/vera_rs/follow`, the takeover between two embedded devices in `crates/engine/vera-embedded/tests/term_takeover.rs`; the temporal side is `FollowDeployment.tla` and `TakeoverReport.tla` |
| DiskANN resident code table | Boundary | in-memory search cache, not observable on the wire; `DiskAnnCodes`; unit tests in `crates/database/db/tests/vector/diskann_resident.rs` |
| P2P delivery liveness | Behavioral (trace) + Boundary | `model_trace.rs` replays recorded runs through `Trace_P2PDelivery.tla`; eventual connectivity, the bounded instance and the restart scenarios stay Boundary |
| Cursor tokens | Boundary | `CursorToken`; tokens pinned by `crates/foundation/cursor/tests/go_fixtures.rs` |
| Per-operation signing choice | Boundary | `SigningOverride`; unit tests on each edge and `signature::per_op_signing` (testo) |
| Backup import write path | Boundary | `BackupImportWritePath.tla`, `BackupImportSigner`; unit tests on each edge and `backup::signed_import`, `backup::import_creator`, `backup::duplicate_alias`, `backup::failed_import` (testo); the drain's deadline is not modelled |
| vera.rs policy creation | Boundary | over abstract IDs: that vera.rs's SHA-256 derivation separates definitions, nonces and creators is vera.rs's and acp's property (their vectors); in-process node tests in `crates/engine/vera-embedded/tests/policy_ids.rs` |
| Policy relation binding identity | Boundary | over a field definition's entries, not its bytes; that the CBOR encoder writes an entry list the same way every time is the encoder's; pinned identities in `crates/engine/query/src/sdl_parse/identity_tests.rs`, unit tests in `crates/foundation/schema/tests/policy_binding_tests.rs` |
| Policy nonce text | Boundary | over digit values; that a character reads back as its digit value in either case is the character table's; unit tests in `crates/engine/acp/tests/policy_nonce_tests.rs` |

```bash
proofs/verify-all.sh                 # TLA + Lean + conformance (behavioral if binary present)
cargo build -p cli                   # produce fresh target/debug/defradb
cargo test -p conformance            # Lean axis + behavioral; DEFRA_CONFORMANCE_BINARY overrides target
                                     # iroh families: DEFRA_CONFORMANCE_IROH_BINARY, else built with --features iroh
```

### Trace validation (P2P delivery)

A `defra` built with `--features model-trace` logs one JSON event per
[`P2PDelivery`](tla/P2PDelivery.tla) action under the `model_trace` log target
(`crates/database/p2p/src/model_trace.rs`; the event table and its code sites are in
[`P2PDelivery_DESIGN.md`](tla/P2PDelivery_DESIGN.md)). Without the feature the
`model_trace!` sites compile to nothing. [`src/model_trace.rs`] reads the
events from each node's log, orders them by time, names the nodes and the heads
of one document, and writes a TLA+ module and TLC configuration that
[`Trace_P2PDelivery.tla`](tla/Trace_P2PDelivery.tla) replays: each event must
be a model step from the state the earlier events left, under the fixed
design's knobs, with the model's invariants holding and the run settled at the
end. A deadlock names the first event the model forbids.

```bash
cargo build -p cli --features iroh,model-trace && cp target/debug/defradb target/defra-trace
DEFRA_TRACE_BINARY=$PWD/target/defra-trace cargo test -p conformance --test tla_conformance -- --ignored model_trace::
```

Each run leaves `events.jsonl`, the module, the configuration and `tlc.out` in
`target/model-trace/<Scenario>/`. A replay is accepted only when TLC starts
from one state and walks past every event, so a trace whose start the model
rules out cannot pass by checking nothing. The recorded runs
`MC_P2PDelivery_Trace_TwoNode` and `MC_P2PDelivery_Trace_HubRelay` and eleven
RED configurations of planted mutants (`MC_P2PDelivery_Trace_Mutants.tla`, one
per replay guard) also run in `tla/run-all.sh`, so the replay is checked
without a binary. Their `\* run-all:` headers say where the replay must end:
`TRACE:<n>` walks `n` states (events + 1) with no error, `DEADLOCK:<l>` stops
at event `l`.

To add a trace for a new scenario:

1. Write a test in `tests/behavioral/model_trace.rs` that builds its cluster
   with `cluster(n)`, connects the nodes and sets every replicator before the
   first write (the model's edges exist from the start), writes one document
   and waits until every node the edges lead to has each write.
2. Call `replay(&cluster, names, edges, &doc, "<Scenario>", story)` with the
   nodes' model names in cluster order, the edges by name and the document to
   follow. It asserts that TLC accepts the run.
3. Assert the steps you meant to exercise are in the trace (`Trace::count`,
   `Trace::steps`), so an empty run cannot pass.
4. To pin the run, copy the generated `MC_P2PDelivery_Trace_<Scenario>.{tla,cfg}`
   into `tla/`, put a `\* run-all: <module> TRACE:<events + 1>` header as the
   cfg's first line, and plant RED mutants of it in a mutants module, each with
   a `\* run-all: <module> DEADLOCK:<index>` header as its cfg's first line.
   `run-all.sh` discovers every top-level `tla/*.cfg` and takes the module and
   verdict from that header alone; a cfg without one fails the run.
5. A code path that takes a model step nobody logs yet gets a
   `p2p::model_trace!(Variant { .. })` at its site, a case in
   `Trace_P2PDelivery.tla`'s `Replay`, and, for a new field, a line in
   `model_trace::step`.

A trace follows one document, and every head in it must be written during the
run. Pull sync (`p2p_collection_add`) runs advisory fetches the model counts only
from one provider, so scenarios replicate through replicators alone. A scenario
that drives a behaviour main still has (a RED of `P2PDelivery`) fails the replay
under the fixed design's knobs; setting that one knob to main's value in the
generated configuration confirms it is the known defect.

## Conventions (follow these in new slices)

- **One model family per concern.** Each family = a base spec (`tla/<Family>.tla`) plus
  thin scenario wrappers (`tla/MC_<Family>_*.tla` + `.cfg`) that `EXTENDS` it. Lean
  mirrors this with a barrel module + focused submodules.
- **Red/green TDD-for-models.** Every claim has a config the *buggy* policy violates (a
  TLC counterexample) and a config where the fix holds. A property that only ever passes
  green proves little.
- **Naming:** invariants/safety `INV_*`; liveness as `<>[]...` properties; scenario
  wrappers `MC_<Family>_<Case>`.
- **Source-anchored.** Every family has a `<Family>_DESIGN.md` grounding the abstraction
  in specific defradb.rs / gents source modules (file:line). Model the real code
  paths, not an abstraction in a vacuum.
- **Lean:** mathlib-free, toolchain pinned, **no `sorry`/`admit`**, and `#print axioms`
  status recorded in `lean/README.md`.

## Boundaries — what is proven vs assumed vs out of scope

Read this before trusting a verdict; it states the model's honest reach.

- **Bounded instances.** TLC runs at small N (2–3 nodes, ≤~6 blocks). These are the
  *minimal witnessing shapes* for each property; conclusions are structural (a guard on a
  fetch, a datum on a block), not quantity-sensitive — but this is exhaustive over the
  bound, not a proof for all deployments.
- **Environment assumptions (encoded, not proven):** `ProviderAvailable` (a fetch needs a
  reachable holder of the block); **eventual connectivity**, with the heads owed by a
  retry marker or a durable pending record, for the convergence liveness results (head
  rediscovery is the embedder's); weak fairness on protocol actions; an **eventually
  serving provider** (strong fairness on some completed fetch) for the SyncOwnership
  dispatch and memory liveness results, whose `Dead` and `Trickle` providers get no
  merge promise. Those results give fairness to the scheduler only, never to a root; the
  memory results give it to each sending peer's retry ledger and to the receiver's answers
  to that peer, never to a scope, and promise nothing to a peer whose durable quota a
  never-serving root can hold.
  The PushBacklog liveness result assumes every running push send ends, by a reply or
  its send timeout; its dispatch fairness is the scheduler's only, never a peer's.
- **Crypto boundary (KMS):** ECIES is abstracted — a node can use an envelope iff it is
  the intended recipient. Real ECIES/IND-CCA security is assumed, not modeled.
- **Float counter divergence (proven, real):** IEEE-754 addition is not associative, so
  float counters are NOT order-independent — proven by `float_add_not_assoc` in
  `lean/DefraConvergence/LocalState.lean`. The 2026-06-03 model→code audit confirmed both
  Go and Rust ship `Float32/64` counters with raw `+` and no mitigation: a real latent
  replica divergence (fix is a Go-parity-constrained product decision, tracked separately).
- **Excluded by design:** key rotation (a node revoked *after* already holding a key is
  out of scope). Model B's `INV_DagComplete` is deliberately relaxed (see `tla/README.md`).
- **Audit outcomes (2026-06-03):** model→code audit of all 9 families confirmed the GREEN
  claims hold in Go+Rust, and surfaced real Go-side gaps the models predicted — `_commits`
  is ACP-ungated in Go (Rust gates it; a known DefraDB limitation), and Go's P2P block
  signature verification is optional with an unverified author/creator field (Rust is
  hardened: mandatory verify + author-binding). See the slice `*_DESIGN.md` for details.
- **Model ≠ code.** These prove properties of the *models*. They are anchored to source by
  the `*_DESIGN.md` docs and bound to the implementation by the `conformance` crate (see
  *Conformance* above) — the Lean axis asserts model vocabularies against live Rust types,
  the TLA axis drives the selected DefraDB binary. What conformance does **not** reach is marked
  `Boundary` in the registry (crypto, eventual connectivity, bounded-N, the gents
  claim substrate): assumed, never asserted against the artifact.

## Regolith adoption bindings

Document arrivals use the pinned engine's `Transaction::append`, with the document
arrival marker as `once_key`. `crates/database/db/src/event/arrivals.rs` never allocates a
position itself; rows and their cursor positions appear only after commit. The
binding in `src/registry/commit_ordered_document_arrivals.rs` is to
[CommitOrderedAppend.tla](https://github.com/sourcenetwork/regolith/blob/055589006356738a31ee3b0e965d8e2a9c5bc057/proofs/tla/CommitOrderedAppend.tla).
Its GREEN Groups/Pipeline/Faults configurations cover dense numbering, commit
order, at-most-once keys and snapshot prefixes. Counter, OnceFromView and
AssignBeforeValidation are negative controls. The engine's model is kept at the
same revision as Cargo.lock rather than copied into this repository. DefraDB's
`arrival_transactions` tests exercise reverse commit order, rollback, duplicate
once keys and reopen through the adapter.

`RetryPreparedInputs.tla` models exact-context provider answers resolved outside
an attempt, kept from request preparation, and reused after a commit conflict;
its RED cases run provider work inside an attempt, clear the memo and repeat
provider work, or drop the answer preparation got so the first attempt ends
asking for it. It does not establish that every remote ACP/Vera/KMS/decrypt call
is lifted out of retry attempts. `RetryMarkerGeneration.tla` models generation
compare-delete and the peer-incarnation fence on clear across forget/re-add,
and the sweep over several scopes: a tick reads one probe and at most one page
after a durable cursor, and a purged document's marker is discharged with only
the tick, the pass and the clock fair. Its mutants read every marker before the
due check, keep the vanished marker, or never move the cursor.
`RetryPushAdmission.tla` checks that queued pushes still own the exact live marker
and satisfy backpressure at admission. Its mutants remove presence, generation
or deadline checks; already-admitted external I/O is outside that boundary. Their
conformance tier is deliberately `Boundary`: these models are not driven against
the public binary. The focused storage and DB tests remain the implementation
checks. `CollectionVersionOCC.tla` separately models why a writer selected against
an old schema version must abort after a concurrent structural put. It remains a
boundary model and does not prove storage's implementation of validation.

`HeadSetCache.tla`, its configurations and `HeadSet/Cache.lean` are retired with
the adapter cache and publication lock. `HeadSet.tla` and `HeadSet/Core.lean`
remain the head-route soundness basis. The Rust/Lean conformance test now imports
Core directly and retains the sibling, pruning, abort and old-snapshot cases.
`InteractiveTxnCounter.tla` and its configurations are retired with counter finalization and `batch_gate`. The historical `MergeQueue` model is also retired with `DocWriteQueue`: its no-mutex RED describes the removed read-modify-write implementation, not engine merge operands. Exactly-once application now relies on ordinary transaction markers, and counter/document mirror dependencies remain validated. The explicit counter-versus-merge regression exercises conflict, rollback and retry convergence. Engine OCC remains a boundary; this retirement does not claim that an old mutex model proves the replacement.

`RetryRegistrationFence.tla` separates token allocation from registration commit.
It checks that a delayed registration cannot cross forget/re-add or replace a
newer pending marker. Its negative variants remove the incarnation or ordering
check. It also models the fan-out caller that registers a committed head with
every replicator at once and queues once all are decided. `INV_FanOutPeerLocal`
requires that a gone, re-incarnated, covered or failed peer is decided on its
own, and that every registered peer is queued. `Red_FanOutAbort` aborts the
fan-out on the first rejection; `Red_NoJoin` queues before every registration
is decided. This
finite model does not verify the Rust implementation.

`RetrySchedule.tla` models the one retry clock a sender keeps per peer. An
acknowledged delivery, live, fenced by a newer marker generation, or replayed,
returns it to the first rung, never later than it was, so a push that fails
after an acknowledgement, or a timeout after a pass the cap cut short, is not
charged the rung an outage earned; a new marker and a reconnect keep the rung,
so a peer that keeps failing still climbs the ladder; and the sweep reads a
deadline past the longest rung, which only a backward step of the wall clock
leaves, as due. Its negative variants keep the escalated clock after any
delivery, a fenced one or a replayed one, restart it on a new marker or a
reconnect, or honor the stepped-back deadline.
`RetrySchedule.Delivery` proves the restart's arithmetic in Lean. Time is
abstract and which marker a bounded pass reaches first is out of scope.

The adapter-owned `Ssi.tla` and `SsiRange.tla` families and their eight TLC
configurations are retired. They modeled the removed `ConflictTracker`, including
its old document-scan carve-out. The real point-read write-skew regression remains
bound to regolith's pinned DefraLevel configurations (`RepeatableRead.tla`, `MC_DefraLevel_*`) as an engine boundary; it does not
claim that every DefraLevel read class provides serializable scans. Historical
survey material describes the retired implementation and is retained as such.

## Client commit outcomes

A successful explicit commit acknowledges `Committed`. On a persistent node,
the committed transaction survives a crash and reopening the same store. Reads
using snapshots taken after acknowledgement see its effects subject to later
writes, query filters, and access control. Existing snapshots keep their view.
An in-memory store provides visibility for the lifetime of that store.

`NotCommitted` means the attempt left no effects. An explicit commit rejected
by typed optimistic validation is in this class. A statement refused before
commit (for example, invalid input, a unique constraint violation, or an
authorization denial) leaves no effects from that statement. Earlier successful
statements in the same open transaction can still commit.

`Unknown` means an effect may survive. Treat storage or completion failures,
a lost response, a timeout, and cancellation after submission as unknown.
A missing or finalized transaction cannot establish the result of a previous
commit for that ID. In particular, resending a commit and receiving “transaction
not found” does not establish that the first attempt aborted.

Embedded callers can classify a returned commit error with
`Error::commit_outcome()`. HTTP explicit commit responses include
`X-DefraDB-Commit-Outcome` when a classification is available. The values are
`committed`, `not_committed`, and `unknown`. Without a response or a recognized
classification, treat errors as unknown. GraphQL exposes classified storage
attempt errors in `errors[].extensions.commitOutcome`.

The HTTP owner can query `GET /api/v0/tx/{id}` for a retained commit outcome.
These records are process-local and bounded, so after restart or eviction use
application evidence, such as reading a precomputed document ID or an
application operation marker in a fresh snapshot. An absent row while the
original attempt can still finish is inconclusive. For writes that cannot be
identified by their resulting state, resolve the outcome before resubmitting.

The engine retries validation conflicts only after the losing attempt has
left no effects. Once a write is acknowledged, a client replay is a new
request. A GraphQL request can contain operations that commit independently,
so the classification of a failed storage attempt applies to that attempt.

Changing an established outcome classification changes the client contract.
The SIGKILL conformance tests exercise process-crash recovery. The
power-loss guarantee relies on the storage engine's immediate durability
mode and the filesystem honoring its sync operations.
