---------------------- MODULE SetMergeDisposition ----------------------
\* The story, in plain words.
\*
\* A set field block arrives from a peer. The block names the collection
\* schema version that wrote it. This node may hold that exact version
\* (active or inactive), or it may not hold it at all.
\*
\* The version that judges the block is its own one when this node holds it,
\* and the active one otherwise. That judging version can declare the field
\* as the block does, with another element kind, with another CRDT family
\* (such as LWW), or not at all. The operation must also match the active
\* version, which may meanwhile have renamed, removed or redeclared the field.
\* The operation can be good, malformed, or carry an invalid element, and the
\* stored set state may hold another element kind.
\*
\* The document itself is stored under a schema version too: the active one, an
\* older or newer compatible one, an incompatible one, an unheld one, or none yet. An applied
\* block decides which version the document is stored under afterwards.
\*
\* What must never happen:
\*   * a block that conflicts with its own held declaration is retried;
\*   * a conflict from a version this node does not hold is terminal;
\*   * a conflict with stored set state is terminal;
\*   * a block lands on an active field its own declaration does not match;
\*   * a held version without the field borrows the active declaration;
\*   * a compatible block is rejected;
\*   * a document on the active version is moved back to the block's older one,
\*     which may lack its other fields;
\*   * a document is stored under a version this node does not hold.
\*
\* Blocks of every other CRDT family are outside this model: the active
\* declaration judges them.
\*
\* Rust code modelled:
\*   crates/database/db/src/merge/merge_handler/field.rs
\*     merge_field_delta_in_txn
\*   crates/database/db/src/merge/merge_handler/field_tagged.rs
\*     merge_field_tagged, tagged_effect_error
\*   crates/database/db/src/merge/merge_handler/composite_persist.rs
\*     persist_merged_document
\*   crates/database/db/src/merge/merge_handler/chunk_identity.rs
\*     exact_collection_version
\*   crates/database/db/src/merge/merge_handler/error.rs
\*     MergeError::disposition
\*   crates/building-blocks/crdt/src/field/registry.rs Crdts::delta
\*   crates/building-blocks/crdt/src/field/set.rs operand_from_op
\* Correspondence:
\*   active      -> block version is the active collection version
\*   inactive    -> block version is stored but no longer active
\*   unheld      -> block version has no stored definition here
\*   exact       -> the block version's own field declaration
\*   activeDecl  -> the active version's field declaration
\*   sameKind    -> a set of the block's element kind
\*   wrongKind   -> a set of another element kind
\*   wrongFamily -> another CRDT family, or a relation, which has none
\*   storedOn    -> the version the document is stored under before the merge
\*   landed      -> the version it is stored under after an applied block
\*   missing     -> the version does not declare the field: never added,
\*                  renamed or removed
\*   retry       -> MergeFailed or MissingMetadata (retryable)
\*   terminalBlock -> BlockDecode (terminal)
\*   terminalFamily -> UnsupportedDelta (terminal)
\*
\* Mode selects the design or a planted bug:
\*   "exact"          GREEN: the design.
\*   "active"         RED: only the active version counts as held, so a held
\*                    inactive version's conflict is retried or applied.
\*   "familyUnheld"   RED: an unheld CRDT-family mismatch is terminal.
\*   "landingFirst"   RED: a field gone from the active version is retried
\*                    before the block is checked, so a block that can never
\*                    merge is retried forever.
\*   "landAnywhere"   RED: the active declaration is not compared, so a set
\*                    operation lands on a field of another type.
\*   "borrowActive"   RED: a held version without the field is judged by the
\*                    active declaration.
\*   "retryCompatible" RED: a compatible block retries instead of applying.
\*   "retryIntrinsic" RED: an invalid block retries instead of being terminal.
\*   "stateTerminal"  RED: a conflict with the stored set state is terminal.
\*   "blockVersion"   RED: the document is always stored under the version the
\*                    block names.
\*   "forceActive" RED: even a compatible stored layout is discarded.
\*   "keepIncompatible" RED: a layout missing a sibling field is kept.
EXTENDS Naturals, TLC

CONSTANTS Mode
\* Which design or planted bug the run uses.
ASSUME Mode \in {"exact", "active", "familyUnheld", "landingFirst",
                 "landAnywhere", "borrowActive", "retryCompatible",
                 "retryIntrinsic", "stateTerminal", "blockVersion", "forceActive", "keepIncompatible"}

\* How this node knows the version the block names.
Versions == {"active", "inactive", "unheld"}
\* What the block's operation is by itself.
Ops == {"good", "malformed", "invalidElement"}
\* How a version declares the field, seen from the block.
Decls == {"sameKind", "wrongKind", "wrongFamily", "missing"}
\* The set state stored for the field: none, or of the block's kind or not.
States == {"none", "sameKind", "wrongKind"}

\* The version the document is stored under before the merge: none yet, the
\* active one, an older or newer compatible one, an incompatible one or an unheld one.
Stored == {"none", "active", "inactive", "newer", "incompatible", "unheld"}

VARIABLES input, outcome, landed
\* input is the chosen merge case; outcome is its disposition; landed is the
\* version the document is stored under once the block applied.
vars == <<input, outcome, landed>>

\* Start before any merge case has been chosen.
Init ==
  \* A harmless placeholder case.
  /\ input = [version |-> "active",
              op |-> "good",
              exact |-> "sameKind",
              activeDecl |-> "sameKind",
              state |-> "none",
              storedOn |-> "none"]
  \* Nothing has been decided yet.
  /\ outcome = "idle"
  \* Nothing has been stored yet.
  /\ landed = "none"

\* Whether this node holds the block's exact schema version.
Held(version) == version /= "unheld"

\* The declaration that must judge the block: its own when held.
Judge(version, exact, activeDecl) ==
  IF Held(version) THEN exact ELSE activeDecl

\* Whether the design under test understands the exact version as held.
\* RED "active" forgets every inactive version.
UnderstoodHeld(version) ==
  IF Mode = "active" THEN version = "active" ELSE Held(version)

\* What a block that is invalid by itself gets.
\* RED "retryIntrinsic" retries it.
Invalid == IF Mode = "retryIntrinsic" THEN "retry" ELSE "terminalBlock"

\* The disposition of one merge case, checks in the order Rust makes them.
Decision(version, op, exact, activeDecl, state) ==
  LET held == UnderstoodHeld(version)
      \* The declaration the design under test judges by. RED "borrowActive"
      \* takes the active one when the block's own version lacks the field.
      decl == IF held /\ ~(Mode = "borrowActive" /\ exact = "missing")
                THEN exact
                ELSE activeDecl
      \* Whether the active field can take the block's value.
      lands == activeDecl = decl
  IN
  \* RED "landingFirst": the field is gone, so retry before any check.
  IF Mode = "landingFirst" /\ activeDecl = "missing" THEN "retry"
  \* Another family: terminal by a held declaration, else retried, because
  \* the block's own definition may still arrive.
  ELSE IF decl = "wrongFamily"
    THEN IF held \/ Mode = "familyUnheld" THEN "terminalFamily" ELSE "retry"
  \* The judging version does not declare the field: nothing to check by.
  ELSE IF decl = "missing" THEN "retry"
  \* The bytes are decoded before the element kind is compared.
  ELSE IF op = "malformed" THEN Invalid
  \* Another element kind: as another family.
  ELSE IF decl = "wrongKind"
    THEN IF held THEN "terminalBlock" ELSE "retry"
  \* No place to land: the elements are still checked, then it waits.
  ELSE IF ~lands /\ Mode /= "landAnywhere"
    THEN IF op = "invalidElement" THEN Invalid ELSE "retry"
  \* Stored state of another kind is compared before the elements.
  \* RED "stateTerminal" refuses the block for good.
  ELSE IF state = "wrongKind"
    THEN IF Mode = "stateTerminal" THEN "terminalBlock" ELSE "retry"
  \* An element no set can hold.
  ELSE IF op = "invalidElement" THEN Invalid
  \* RED "retryCompatible" retries a block that should apply.
  ELSE IF Mode = "retryCompatible" THEN "retry"
  \* Everything matches.
  ELSE "apply"

\* Compatibility covers the whole composite, including every sibling write.
\* The version the document is stored under after an applied block.
Landing(version, storedOn) ==
  \* RED "blockVersion": always the one the block names.
  IF Mode = "blockVersion" THEN version
  \* A document on the active version stays there.
  ELSE IF Mode = "forceActive" THEN "active"
  ELSE IF Mode = "keepIncompatible" /\ storedOn = "incompatible" THEN storedOn
  ELSE IF storedOn = "active" THEN "active"
  \* A different held layout can contain additional fields.
  ELSE IF storedOn \in {"inactive", "newer"} THEN storedOn
  \* Nothing held to stay on: the active version.
  ELSE "active"

\* Try one merge case and record its disposition.
Merge(version, op, exact, activeDecl, state, storedOn) ==
  \* Remember the case, so the invariants can judge the outcome.
  /\ input' = [version |-> version,
               op |-> op,
               exact |-> exact,
               activeDecl |-> activeDecl,
               state |-> state,
               storedOn |-> storedOn]
  \* Decide it.
  /\ outcome' = Decision(version, op, exact, activeDecl, state)
  \* Only an applied block stores the document.
  /\ landed' = IF outcome' = "apply" THEN Landing(version, storedOn) ELSE "none"

\* Any combination may arrive, in any order.
Next ==
  \E v \in Versions, o \in Ops, e \in Decls, a \in Decls, s \in States,
     d \in Stored :
    \* On the active version, its own and the active declaration are one.
    /\ (v = "active" => e = a)
    /\ Merge(v, o, e, a, s, d)

\* Start idle, then judge cases forever.
Spec == Init /\ [][Next]_vars

\* The judging declaration of the case just decided.
Judged == Judge(input.version, input.exact, input.activeDecl)

\* Whether a terminal answer was given.
Terminal == outcome \in {"terminalBlock", "terminalFamily"}

\* Promise: only a bad operation or a held conflicting declaration is final.
INV_NoFalseTerminal ==
  Terminal
    => \/ input.op /= "good"
       \/ Held(input.version) /\ input.exact \in {"wrongKind", "wrongFamily"}

\* Promise: a conflict with the block's own held declaration is final,
\* whatever became of the field in the active version.
INV_HeldConflictsTerminal ==
  outcome /= "idle" /\ Held(input.version)
    /\ input.exact \in {"wrongKind", "wrongFamily"}
    => Terminal

\* Promise: a conflict judged by the active fallback is retried. Malformed
\* bytes are final once the family matches.
INV_UnheldConflictsRetry ==
  outcome /= "idle" /\ ~Held(input.version)
    /\ (\/ input.activeDecl = "wrongFamily"
        \/ input.activeDecl = "wrongKind" /\ input.op /= "malformed")
    => outcome = "retry"

\* Promise: a judging version without the field retries, whatever the
\* active version declares.
INV_MissingRetries ==
  outcome /= "idle" /\ Judged = "missing" => outcome = "retry"

\* Promise: stored state of another kind is retried once the bytes decode.
INV_StoredStateRetries ==
  outcome /= "idle" /\ input.op /= "malformed" /\ input.state = "wrongKind"
    /\ Judged = "sameKind" /\ input.activeDecl = "sameKind"
    => outcome = "retry"

\* Promise: a block applies only when it is valid and both its judging
\* declaration and the active field match, with no conflicting state.
INV_ApplyOnlyCompatible ==
  outcome = "apply"
    => /\ input.op = "good"
       /\ Judged = "sameKind"
       /\ input.activeDecl = "sameKind"
       /\ input.state /= "wrongKind"

\* Promise: a block with nothing against it applies.
INV_CompatibleApplies ==
  outcome /= "idle" /\ input.op = "good" /\ Judged = "sameKind"
    /\ input.activeDecl = "sameKind" /\ input.state /= "wrongKind"
    => outcome = "apply"

\* Promise: a document on the active version stays on it, so an older block
\* never drops the fields its own version lacks.
INV_ActiveStays ==
  outcome = "apply" /\ input.storedOn = "active" => landed = "active"

\* Promise: an applied block leaves its document on a version this node holds.
INV_LandsOnHeldVersion ==
  outcome = "apply" => landed \in {"active", "inactive", "newer"}

\* Promise: Keep a held layout that carries all sibling writes.
INV_CompatibleStoredStays ==
  outcome = "apply" /\ input.storedOn \in {"inactive", "newer"} => landed = input.storedOn

\* Promise: Move to the active layout if any sibling requires it.
INV_IncompatibleUsesActive ==
  outcome = "apply" /\ input.storedOn = "incompatible" => landed = "active"

\* Promise: once the family matches, malformed bytes are final; once the kind
\* matches too, so is an invalid element, unless stored state conflicts first.
INV_IntrinsicTerminal ==
  /\ outcome /= "idle" /\ input.op = "malformed"
       /\ Judged \in {"sameKind", "wrongKind"}
       => outcome = "terminalBlock"
  /\ outcome /= "idle" /\ input.op = "invalidElement" /\ Judged = "sameKind"
       /\ (input.activeDecl /= "sameKind" \/ input.state /= "wrongKind")
       => outcome = "terminalBlock"

=============================================================================
