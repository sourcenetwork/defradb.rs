# DeferredAcp — Deferred-ACP overlay consistency (TLA+)

Backlog item #2 (`proofs/README.md` Coverage map / `survey/query-plan.md`): *Deferred-ACP
overlay consistency — a txn-local ACP projection gates reads exactly as the committed state
would; fail-closed across commit/rollback.*

This slice models the **deferred-ACP overlay**: the registrations an explicit DefraDB
transaction has written but not committed. A create in the transaction records its
operation in the policy's relationship log, and the judge writes the access view, in that
transaction (`DB::record_create`, `judge`). Access checks within the txn read through the
provider bound to it (`ZanzibarDocumentACP::bind_transaction`), which reads that view; the
writes reach committed state only when the storage txn commits.

It is **distinct from the Acp and Commits slices**, which both assume an *already-committed*
ACP state (Zanzibar soundness + revocation cache; dual-path commit gating). This slice is the
only one that models the **uncommitted projection → committed transition** itself: isolation
between concurrent txns, atomic commit-time hook application, no-op rollback, and the
fail-closed gate across the projected→committed boundary.

The model reads an unregistered object as nobody's, as the engine does since unknown
objects stopped being public (`defra.acp.documents.unknown_unread`). Nothing unregisters an
object any more: a delete and a purge leave the log alone (`DeletedHistory.tla`).
Branchable collection inheritance is outside this slice.

## Property

The model proves, over all interleavings of **two concurrent txns** doing create / read /
commit / rollback:

| Invariant | Statement |
|---|---|
| `INV_FailClosedActive` | **Headline.** Every read the overlay GRANTED is, at the instant of the grant, also granted by the ground-truth ACP rule over the committed state that *this txn's own commit would produce* (`committed (+) proj[t]`). An in-flight projection never grants access the committed state would deny. |
| `INV_NoCrossTxnLeak` | **Isolation.** A read granted when the txn had NO projection of its own for the doc must be granted by the BARE committed state — never justified by a *sibling* txn's uncommitted projection. |
| `INV_RollbackNoOp` | **Atomicity / abort.** A rolled-back txn changes committed ACP not at all (ghost bit `rbDirtied`, set exactly when a rollback path mutates `committed`, stays FALSE). |
| `INV_TypeOK` | type invariant. |

### Independent oracle (why GREEN is not vacuous)

Correctness is judged from `committed` — the actually-committed ACP registration state — via
`Grant(state, d, r)`, the ACP rule (`Unregistered ⇒ nobody`; `Registered{o} ⇒
only the authenticated identity o`). This is **not** the overlay's own decision
(`OverlayGrant`). The `Read` action records, for each granted read, the *oracle* verdict
`Grant(ProspectiveCommitted(t), d, r)` computed by the independent `Grant`. `ProspectiveCommitted(t)`
is `committed` overlaid with **t's own projection only** — exactly what t's commit hooks
produce — so a buggy overlay that grants more than ground truth cannot make the invariant
vacuously true. The `RollbackNoOp` ghost bit is set by the `Rollback` action itself
independently of who rolled back or what they projected.

**Vacuity self-check (run, observed):** three negated reachability probes against the GREEN
config are each reported **violated** by TLC — i.e. GREEN actually reaches the interesting
states, so the invariants hold over a non-trivial space:

- `NoProjectedReadGranted` violated → a read is actually granted through a projection (or by a
  committed txn), not only by the committed fall-through.
- `NoCommittedChange` violated → a commit takes real effect (`committed` changes from init).
- `NotBothFinished` violated → both txns reach terminal (committed/rolledback) states.

## Source anchors

### Rust (this repo) — the mechanism under test

| Symbol in model | Code | Anchor |
|---|---|---|
| `Reg(o)` (a projected registration and its owner) | the create operation and the owner grant the judge writes into the view | `DB::record_create` in `crates/database/db/src/access/relationships/create.rs`, `judge` in `crates/database/db/src/access/relationships/judge.rs` |
| `proj[t]` (the txn's own ACP writes) | the transaction's own writes to the log and the view | `DbTxn::acpstore` in `crates/database/db/src/txn/mod.rs` |
| `proj[t][d] := Reg(o)` (`Register` action) | a create in the transaction: `register_created_doc` takes the DocID, `record_create` records the create | `crates/database/db/src/write/autocommit/helpers.rs`, `crates/database/db/src/write/create.rs` |
| `EffectiveProj` / `OverlayGrant` (the gate: the transaction's own view) | the provider bound to the transaction, reading its view | `ZanzibarDocumentACP::bind_transaction`, `ZanzibarDocumentACP::check_doc_access` in `crates/engine/acp/src/zanzibar/acp/document_acp.rs` |
| `OwnerCheck="Strict"` (Registered grants only to owner) | acp.rs's evaluation over the view: the owner holds every permission | `ZanzibarDocumentACP::check_doc_access` |
| `Unregistered ⇒ nobody` | an object the view does not hold is nobody's | `ZanzibarDocumentACP::check_doc_access` |
| `Commit` applies the projection atomically (one action) | the storage transaction's commit publishes its log and view writes with its rows | `DbTxn::commit` in `crates/database/db/src/txn/mod.rs` |
| `Rollback` changes nothing | the writes are the transaction's own, dropped by `DbTxn::discard` | `crates/database/db/src/txn/mod.rs` |

### Go (origin/develop — the live upstream, not the stale checkout)

The Rust deferred overlay is a **Rust-specific** mechanism; Go has no txn-local projection that
gates reads before commit. In Go, document registration runs **synchronously** against the live
document-ACP, and access checks read the live ACP directly:

| Concept | Anchor |
|---|---|
| `registerDocWithACP` calls `RegisterDocObject` synchronously (no projection/overlay) | `internal/db/collection_acp.go:31-46` |
| `RegisterDocOnCollectionWithDocumentACP` → `documentACP.RegisterDocObject(...)` directly | `internal/db/acp/register.go:23-51` |
| `checkAccessOfDocWithACP` reads live ACP (`CheckAccessOfDocOnCollectionWithACP`) — no projection | `internal/db/collection_acp.go:48-72` |
| Go's txn-local staging analog: `txn.OnSuccess(...)` deferred side-effects (e.g. `doc.Clean()`) wait for commit success, mirroring the same "delay state side-effects until commit" discipline the Rust hooks follow | `internal/db/document.go:506-507` |

**Audit note (for `proofs/README.md` Boundaries):** the Rust overlay's *value-add* over Go is
that, within an explicit txn, a just-created doc's reads are gated by the projection *before*
the real ACP write lands at commit. The committed-state oracle in this slice is exactly what
Go computes synchronously, so the model's GREEN claim — "projection gates as committed would" —
is the Rust mechanism reproducing Go's semantics one phase early, fail-closed. The hazards the
RED variants expose (shared overlay across txns, hooks on rollback, owner-check bypass) are
Rust-implementation hazards with no Go counterpart, which is precisely why they are worth a
model.

## Scenarios (red/green)

| Config | Knobs | Verdict | Mechanism toggled |
|---|---|---|---|
| `MC_DeferredAcp_Green` | `PerTxn / NoHooks / Strict` | **GREEN — all hold** | correct mechanism |
| `MC_DeferredAcp_Red_SharedOverlay` | `Shared / NoHooks / Strict` | **RED** — `INV_FailClosedActive` *and* `INV_NoCrossTxnLeak` violated | one projection shared by both txns, not one view each; txn B reads off txn A's uncommitted projection → access B's own commit would never grant |
| `MC_DeferredAcp_Red_RollbackHooks` | `PerTxn / RunHooks / Strict` | **RED** — `INV_RollbackNoOp` violated | rollback applies the projected writes (as if a discard committed them) → committed ACP mutated though the txn aborted |
| `MC_DeferredAcp_Red_OwnerBypass` | `PerTxn / NoHooks / Any` | **RED** — `INV_FailClosedActive` violated | overlay grants a projected `Registered{owner}` to ANY authenticated identity (the owner check dropped) → a stranger reads what committed denies |

The `SharedOverlay` case violates `INV_NoCrossTxnLeak` even checked alone (verified) — the
dedicated isolation invariant is not subsumed by the headline; it pins the cross-txn-leak
property by name.

## Run / verify

```bash
cd proofs/tla
export JAVA=/opt/homebrew/opt/openjdk/bin/java   # or any JDK 11+; the tlc wrapper also honors JAVA_HOME
./tools/tlc -metadir states/b_dacp_green -config MC_DeferredAcp_Green.cfg              MC_DeferredAcp_Green.tla
./tools/tlc -metadir states/b_dacp_so    -config MC_DeferredAcp_Red_SharedOverlay.cfg MC_DeferredAcp_Red_SharedOverlay.tla
./tools/tlc -metadir states/b_dacp_rb    -config MC_DeferredAcp_Red_RollbackHooks.cfg MC_DeferredAcp_Red_RollbackHooks.tla
./tools/tlc -metadir states/b_dacp_ob    -config MC_DeferredAcp_Red_OwnerBypass.cfg   MC_DeferredAcp_Red_OwnerBypass.tla
```

Observed: GREEN reports "No error has been found" (1072 distinct states). Each RED reports
the named invariant "is violated" with a concrete two-txn counterexample trace.

## Boundaries

- **Bounded instance:** 2 txns, 2 docs, 2 candidate owners + the anonymous principal, ≤2
  creates per txn. `d1` starts committed-Registered to `u1`, `d2` is free for a create; both
  are protected, so any over-grant or any cross-txn leak is a real violation. Two txns that
  create the same `d2` both commit here; on a node one of them conflicts on the DocID
  mapping, which `RegisterDocOnce.tla` and `CreateGate.tla` cover. This is the minimal
  witnessing shape; conclusions are structural (the gate, the isolation boundary, the
  commit-vs-rollback split), not quantity-sensitive.
- **Abstracted:** the actual Zanzibar/`DocumentACP` relation evaluation is collapsed into the
  `Grant` rule (Unregistered ⇒ nobody; Registered{owner} ⇒ owner-only). Branchable collection inheritance is not modeled. Multi-relation policies,
  and the bearer token a settlement runs under
  are out of scope — modeled as an atomic, total commit application. The relation engine itself
  is the Acp slice's job and is exercised by `--test acp`.
- **Modeled as atomic:** commit applies the transaction-local projection in one TLA+ action.
  Storage transaction atomicity and isolation are assumed engine boundaries, not discharged
  by this model.
- **Out of scope here:** the per-request identity/JWT authentication that produces
  `Identity::Authenticated(did)` (the Auth/Jwt slices); the dual-path User-vs-Commits gating
  (the Commits slice). This slice assumes those gates and models only the deferred overlay on
  top of committed ACP.
- **Integrator TODO:** no automated model↔code conformance harness yet (repo-wide policy,
  `proofs/README.md` "Model ≠ code"). Keep anchors in step manually if `document_acp.rs` changes
  the bound provider or the owner check, or if `ZanzibarDocumentACP::bind_transaction` stops
  reading through the transaction's own view.
- **Integrator TODO (run-all):** the four `MC_DeferredAcp_*` configs below
  must run in `proofs/tla/run-all.sh` (it now picks up every top-level
  `*.cfg`, taking the module and verdict from each cfg's `\* run-all:` header,
  so no row is added to the script itself):

```
  "MC_DeferredAcp_Green.cfg              MC_DeferredAcp_Green.tla              GREEN"  # deferred-acp overlay correct
  "MC_DeferredAcp_Red_SharedOverlay.cfg  MC_DeferredAcp_Red_SharedOverlay.tla  RED"   # deferred-acp: cross-txn projection leak
  "MC_DeferredAcp_Red_RollbackHooks.cfg  MC_DeferredAcp_Red_RollbackHooks.tla  RED"   # deferred-acp: hooks run on rollback
  "MC_DeferredAcp_Red_OwnerBypass.cfg    MC_DeferredAcp_Red_OwnerBypass.tla    RED"   # deferred-acp: projected owner-check bypass
```
