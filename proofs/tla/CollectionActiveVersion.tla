---------------------- MODULE CollectionActiveVersion ----------------------
\* The story, in plain words.
\*
\* A collection has one version selected by its name: version 2. Version 1 is
\* an older, inactive version. A client patches version 1 and asks for a new
\* derived version. The patch either omits IsActive or sets it to false.
\*
\* Deriving from an inactive version must keep the derivative inactive when
\* IsActive is omitted, and explicit false must keep it inactive too. The
\* version selected by the collection name must remain the only active one.
\*
\* What must never happen: a patch leaves two versions active at once, so the
\* name no longer identifies the only active version - INV_OneActive.
\*
\* Rust: crates/database/db/src/definition/patch/store.rs DB::store_new_version.
\* The tests binding this model are
\* collection_version::updates::inactive_branch. The SQL/JSON patch parser is
\* outside this model: the events are already-decoded version writes.
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS InheritInactive, RespectExplicitFalse
\* InheritInactive TRUE: omitting IsActive copies the parent's activity (GREEN).
\* InheritInactive FALSE: omitting IsActive activates the derivative (RED).
\* RespectExplicitFalse TRUE: IsActive=false keeps the derivative inactive (GREEN).
\* RespectExplicitFalse FALSE: IsActive=false is ignored (RED).

VARIABLES versions, active, selected, phase
\* versions is the set of stored version numbers.
\* active is the set of versions marked active.
\* selected is the version the collection name currently resolves to.
\* phase is "start" before the one patch, "done" after it, and never goes back.

vars == <<versions, active, selected, phase>>
\* The whole state, for TLA+'s stuttering steps.

Init == /\ versions = {1, 2}
        \* Version 1 is inactive and version 2 is active.
        /\ active = {2}
        \* The collection name currently selects version 2.
        /\ selected = 2
        \* No patch has run yet.
        /\ phase = "start"
\* The initial state has one inactive parent and one selected active version.

Omitted(old, new) ==
  /\ phase = "start"
  \* The patch derives a new version from the old one.
  /\ versions' = versions \cup {new}
  \* The bug activates the derivative even though its parent is inactive.
  /\ active' = IF InheritInactive THEN active ELSE active \cup {new}
  \* The collection name does not move: it still selects version 2.
  /\ selected' = selected
  \* The single patch has finished.
  /\ phase' = "done"
\* Patch inactive version 1 without writing IsActive; the new version is 3.

ExplicitFalse(old, new) ==
  /\ phase = "start"
  \* The patch derives a new version from the old one.
  /\ versions' = versions \cup {new}
  \* Explicit false leaves the derivative inactive when respected.
  /\ active' = IF RespectExplicitFalse THEN active ELSE active \cup {new}
  \* The collection name does not move: it still selects version 2.
  /\ selected' = selected
  \* The single patch has finished.
  /\ phase' = "done"
\* Patch inactive version 1 with IsActive=false; the new version is 4.

Next == Omitted(1, 3) \/ ExplicitFalse(1, 4)
\* The only steps are one of the two patch cases.

Spec == Init /\ [][Next]_vars
\* The specification is the initial state followed by one patch or stuttering.

INV_OneActive == active = {selected}
\* The invariant promises that the selected version is the only active one.
=============================================================================
