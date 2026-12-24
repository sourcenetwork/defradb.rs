---------------------- MODULE SetMergeDisposition ----------------------
\* The story, in plain words.
\*
\* A set field block arrives from a peer. The block names the collection
\* schema version that wrote it. This node may hold that exact version
\* (active or inactive), or it may not hold it at all.
\*
\* The block's operation can match its own declaration, use another set
\* element kind, use another CRDT family (such as LWW), or be invalid by
\* itself (malformed or carrying an invalid element). Stored set state may
\* also have changed element kind.
\*
\* What must never happen:
\*   * a block whose own declaration is held and differs is not rejected;
\*   * a conflict from a version this node does not hold is terminal;
\*   * a conflict with stored set state is terminal;
\*   * a compatible block is rejected.
\*
\* Rust code modelled:
\*   crates/database/db/src/merge/merge_handler/field.rs
\*     merge_field_delta_in_txn
\*   crates/database/db/src/merge/merge_handler/field_tagged.rs
\*     merge_field_tagged
\*   crates/database/db/src/merge/merge_handler/chunk_identity.rs
\*     exact_collection_version
\*   crates/database/db/src/merge/merge_handler/field_ops.rs source_collection
\*   crates/database/db/src/merge/merge_handler/error.rs
\*     MergeError::disposition
\*   crates/building-blocks/crdt/src/field/registry.rs Crdts::delta
\* Correspondence:
\*   active      -> block version is the active collection version
\*   inactive    -> block version is stored but no longer active
\*   unheld      -> block version has no stored definition here
\*   exact       -> block version's own field declaration relative to the op
\*   activeDecl  -> active fallback declaration relative to the op
\*   wrongKind   -> same CRDT family, different element kind
\*   wrongFamily -> another CRDT family
\*   retry       -> MergeFailed (retryable)
\*   terminalBlock -> BlockDecode (terminal)
\*   terminalFamily -> UnsupportedDelta (terminal)
\*
\* Mode selects the design or a planted bug:
\*   "exact"        GREEN: only a held exact version makes declaration
\*                  conflicts terminal; unheld family conflicts retry.
\*   "active"       RED: only the active version counts as held, so a held
\*                  inactive version retries forever.
\*   "familyUnheld" RED: an unheld CRDT-family mismatch is terminal.
\*   "retryCompatible" RED: a compatible block retries instead of applying.
\*   "retryIntrinsic"  RED: an intrinsically invalid block retries instead
\*                      of being terminal.
EXTENDS Naturals, TLC

CONSTANTS Mode
\* Which design or planted bug the run uses.
ASSUME Mode \in {"exact", "active", "familyUnheld", "retryCompatible", "retryIntrinsic"}

Versions == {"active", "inactive", "unheld"}
Ops == {"sameKind", "wrongKind", "wrongFamily", "malformed", "invalidElement"}
Decls == {"sameKind", "wrongKind", "wrongFamily"}
States == {"none", "sameKind", "wrongKind"}

VARIABLES input, outcome
\* input is the chosen merge case; outcome is its disposition.
vars == <<input, outcome>>

\* Start before any merge case has been chosen.
Init ==
  /\ input = [version |-> "active",
              op |-> "sameKind",
              exact |-> "sameKind",
              activeDecl |-> "sameKind",
              state |-> "none"]
  /\ outcome = "idle"

\* Whether this node holds the block's exact schema version.
Held(version) == version /= "unheld"

\* Whether the design under test understands the exact version as held.
\* RED "active" forgets every inactive version.
UnderstoodHeld(version) ==
  IF Mode = "active" THEN version = "active" ELSE Held(version)

\* Whether the block itself is invalid, terminal on every replay.
Intrinsic(op) == op \in {"malformed", "invalidElement"}

\* The disposition of one merge case under the selected mode.
Decision(version, op, exact, activeDecl, state) ==
  LET understoodHeld == UnderstoodHeld(version)
      \* Use the block version's exact declaration when understood held;
      \* otherwise the active fallback declaration.
      decl == IF understoodHeld THEN exact ELSE activeDecl
  IN
  IF Intrinsic(op)
    THEN IF Mode = "retryIntrinsic" THEN "retry" ELSE "terminalBlock"
    \* A family mismatch is terminal only when held, or in the planted bug
    \* that does not distinguish an unheld future declaration.
    ELSE IF decl = "wrongFamily"
      THEN IF understoodHeld \/ Mode = "familyUnheld"
             THEN "terminalFamily"
             ELSE "retry"
    \* A set element-kind conflict is terminal only when the exact holding
    \* version declares another kind.
    ELSE IF decl = "wrongKind"
      THEN IF understoodHeld THEN "terminalBlock" ELSE "retry"
    \* Stored state that changed kind can be made consistent later.
    ELSE IF state = "wrongKind"
      THEN "retry"
    ELSE IF Mode = "retryCompatible"
      THEN "retry"
    ELSE "apply"

\* Try one merge case and record its disposition.
Merge(version, op, exact, activeDecl, state) ==
  /\ input' = [version |-> version,
               op |-> op,
               exact |-> exact,
               activeDecl |-> activeDecl,
               state |-> state]
  /\ outcome' = Decision(version, op, exact, activeDecl, state)

\* On an active version the exact and active declarations are the same.
Case(version, op, exact, activeDecl, state) ==
  /\ version \in Versions
  /\ op \in Ops
  /\ exact \in Decls
  /\ activeDecl \in Decls
  /\ (version = "active" => exact = activeDecl)
  /\ state \in States
  /\ Merge(version, op, exact, activeDecl, state)

Next == \E v \in Versions, o \in Ops, e \in Decls,
             a \in Decls, s \in States : Case(v, o, e, a, s)

Spec == Init /\ [][Next]_vars

\* A terminal refusal that is not intrinsic requires a held exact conflict.
INV_NoFalseTerminal ==
  outcome \in {"terminalBlock", "terminalFamily"} /\ ~Intrinsic(input.op)
    => Held(input.version) /\ input.exact /= "sameKind"

\* A held version whose exact declaration conflicts is terminal.
INV_HeldConflictsTerminal ==
  outcome /= "idle" /\ Held(input.version) /\ ~Intrinsic(input.op)
    /\ input.exact /= "sameKind"
    => outcome \in {"terminalBlock", "terminalFamily"}

\* An unheld version's fallback conflict is never terminal.
INV_UnheldConflictsRetry ==
  outcome /= "idle" /\ ~Held(input.version) /\ ~Intrinsic(input.op)
    /\ input.activeDecl /= "sameKind"
    => outcome = "retry"

\* Stored state whose kind differs from a matching declaration retries.
INV_StoredStateRetries ==
  outcome /= "idle" /\ ~Intrinsic(input.op) /\ input.state = "wrongKind"
    /\ (IF Held(input.version)
          THEN input.exact
          ELSE input.activeDecl) = "sameKind"
    => outcome = "retry"

\* A block applies only when it is valid, its effective declaration
\* matches, and stored state does not conflict.
INV_ApplyOnlyCompatible ==
  outcome = "apply"
    => ~Intrinsic(input.op)
       /\ (IF Held(input.version)
             THEN input.exact
             ELSE input.activeDecl) = "sameKind"
       /\ input.state /= "wrongKind"

\* A block whose effective declaration and stored state match applies.
INV_CompatibleApplies ==
  outcome /= "idle" /\ ~Intrinsic(input.op)
    /\ (IF Held(input.version)
          THEN input.exact
          ELSE input.activeDecl) = "sameKind"
    /\ input.state /= "wrongKind"
    => outcome = "apply"

\* A block invalid by itself is terminal.
INV_IntrinsicTerminal ==
  outcome /= "idle" /\ Intrinsic(input.op) => outcome = "terminalBlock"

=============================================================================
