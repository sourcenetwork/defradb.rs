---- MODULE PinReadAuthorization ----
\* The story, in plain words.
\*
\* A governed collection has a policy-less version (Old) holding a retained
\* document and a bound, active version (Bound) that carries a policy. A
\* caller may ask for a read through either version, an inactive one
\* included, as Go's C bindings allow (CollectionOptions' version).
\*
\* A read through Bound is authorized against Bound's policy; a read through
\* Old must be authorized the same way, because the policy that governs the
\* collection is the active version's. Serving and `_commits` resolve a
\* retained block's policy through the active version already
\* (BindExistingPolicy); this model is the request that names the version.
\*
\* Who acts: one caller per run, either the owner (admitted by the policy)
\* or a stranger (not admitted), reading one document through one pinned
\* version or through the active one. A binding may commit between reads.
\*
\* What must never happen:
\*   1. once a binding is in a read's snapshot, a stranger's read returns
\*      the document - INV_PinnedReadAuthorized;
\*   2. a read decides by a policy its own snapshot does not contain -
\*      INV_PolicyFromOwnSnapshot.
\*
\* The guards are two constants:
\*   UseActivePolicy - a pinned read resolves its policy through the
\*     collection's active version instead of the pinned record's own.
\*     MC_PinReadAuthorization_Red_NoActivePolicy turns it off, so a pinned
\*     read serves the retained document to anyone.
\*   UseOwnSnapshot - the policy read sees the read's snapshot rather than
\*     the database's current commit. MC_PinReadAuthorization_Red_ProcessWidePolicy
\*     turns it off, so a read opened before the binding decides by the
\*     policy the binding wrote afterwards.
\*
\* Rust: crates/engine/query/src/runner/pinned.rs PinnedProvider and
\* crates/engine/query/src/txn/collections.rs TxnCollections both use
\* crates/engine/query/src/collection_provider.rs with_effective_policy
\* to ask CollectionProvider::effective_policy_for_version;
\* crates/database/db/src/collection/provider.rs
\* TxnCollectionProvider::effective_policy_for_version (the snapshot-scoped
\* read) and DB::effective_policy_for_version in
\* crates/database/db/src/collection/ops/lookup.rs (the process-wide one);
\* crates/engine/query/src/planner/builder/mod.rs Planner::acp_read;
\* crates/engine/query/src/runner/commits.rs (the `_commits` filter).
EXTENDS Naturals

CONSTANTS
  Old,              \* the policy-less version holding the retained document
  Bound,            \* the active, bound version
  UseActivePolicy,  \* TRUE: a pinned read resolves the active version's policy
  UseOwnSnapshot,   \* TRUE: a read decides by the policy its snapshot holds
  MaxSteps          \* bounds the run

VARIABLES
  committed, \* whether the binding has committed in the database
  snapshot,  \* whether that binding is in the current read's snapshot
  pinned,    \* the version the read names (Old or Bound)
  reader,    \* who reads: "owner" or "stranger"
  visible,   \* whether the read returned the document
  steps      \* how many steps have run

vars == <<committed, snapshot, pinned, reader, visible, steps>>

\* The policy a read through `version` is authorized against. `seen` is
\* whether the binding is in the read's own snapshot, and `committed` then
\* stands for whether it is in the database at all: a read resolving through
\* its own snapshot answers by `seen`, one resolving process-wide answers by
\* `committed` and so can see a binding its snapshot never held.
\* "none" means no policy at all, which the read treats as public.
GoverningPolicy(version, seen) ==
  LET policy_in(whether) ==
        IF ~whether THEN "none"
        ELSE IF UseActivePolicy THEN "bound"
        ELSE IF version = Bound THEN "bound" ELSE "none"
  IN IF UseOwnSnapshot THEN policy_in(seen) ELSE policy_in(committed)

\* Every variable has the kind of value it should.
TypeOK ==
  /\ committed \in BOOLEAN
  /\ snapshot \in BOOLEAN
  /\ pinned \in {Old, Bound}
  /\ reader \in {"owner", "stranger"}
  /\ visible \in BOOLEAN
  /\ steps \in 0..MaxSteps

\* Nothing has run: no read has returned a document, and the binding has
\* not committed, so no read can hold it in its snapshot yet.
Init ==
  /\ committed = FALSE
  /\ snapshot = TRUE
  /\ pinned = Bound
  /\ reader = "stranger"
  /\ visible = FALSE
  /\ steps = 0

\* One more step may run while the run has steps left.
Step == steps < MaxSteps /\ steps' = steps + 1

\* A read is one step: it names a version, picks a reader, takes the binding
\* as its own snapshot sees it (never holding a binding that has not
\* committed), and returns the document only when the policy that snapshot
\* gives admits the reader. A version no policy governs is served as public,
\* as the code treats a collection without a policy; that is the leak when
\* the binding is real but the read missed it.
Read ==
  /\ Step
  /\ snapshot' \in BOOLEAN
  /\ snapshot' => committed
  /\ pinned' \in {Old, Bound}
  /\ reader' \in {"owner", "stranger"}
  /\ visible' = (
       \/ GoverningPolicy(pinned', snapshot') = "none"
       \/ (GoverningPolicy(pinned', snapshot') = "bound" /\ reader' = "owner")
     )
  /\ UNCHANGED committed

\* The binding commits. A read after this may hold it in its snapshot; a
\* read whose snapshot predates it still must not decide by it.
CommitBinding ==
  /\ Step
  /\ committed' = TRUE
  /\ UNCHANGED <<snapshot, pinned, reader, visible>>

\* A run that reached its step bound stops with a stuttering step, so a green
\* run finishes without a deadlock.
Done == steps = MaxSteps /\ UNCHANGED vars

\* Every step is a read, a commit of the binding, or the final stutter.
Next ==
  \/ Read
  \/ CommitBinding
  \/ Done

\* The initial state, then every step above, forever.
Spec == Init /\ [][Next]_vars

\* Once a binding is in a read's snapshot, a stranger never sees the
\* document, whichever version its read names. Before the binding the
\* collection is ungoverned, so the document is public and that is correct.
INV_PinnedReadAuthorized == (snapshot /\ reader = "stranger") => ~visible

\* A read decides by the policy its own snapshot wrote: a read whose
\* snapshot predates the binding resolves no policy, whatever the database
\* holds now. This is the guard UseOwnSnapshot carries, and dropping it is
\* what MC_PinReadAuthorization_Red_ProcessWidePolicy makes fail.
INV_PolicyFromOwnSnapshot == ~snapshot => GoverningPolicy(pinned, snapshot) = "none"

====
