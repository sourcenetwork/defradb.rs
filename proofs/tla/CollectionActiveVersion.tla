---------------------- MODULE CollectionActiveVersion ----------------------
\* The story, in plain words.
\*
\* A collection has versions, and the name of the collection selects the one
\* active version. Version 1 is an older, inactive version and version 2 is
\* the active one the name selects. A client patches a version (the parent)
\* and so derives a new version from it. The patch writes the new version's
\* IsActive as true or false, or copies a value into it, or leaves it out.
\* It may also switch off the version the name selects.
\*
\* When IsActive is left out, the new version takes its parent's activity: a
\* new version of the active version becomes the active one (the parent is
\* switched off and the name moves to it), a new version of an inactive
\* version stays inactive. Validation then checks that at most one version
\* is active, and the activity it approved is the activity that is stored.
\*
\* A collection can have no active version. What must never happen is two
\* active versions, a lost copy, or a patch leaving IsActive out being refused, since
\* nothing valid is rejected (INV_OmittedAccepted).
\*
\* Rust: crates/database/db/src/definition/patch/mod.rs DB::patch_collection_with_txn
\* (the omitted default, applied before validation) and explicitly_activated
\* (which operations write IsActive);
\* crates/foundation/schema/src/definition_validation/update_validators.rs
\* validate_single_version_active (the validation);
\* crates/database/db/src/definition/patch/store.rs DB::store_new_version (the
\* store). The tests binding this model are
\* collection_version::updates::inactive_branch. The JSON patch parser is
\* outside this model: the events are already-decoded version writes.
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS InheritParent, ValidateStored, CountCopy, DeactivateParent, MaxVersion
\* InheritParent TRUE: a left-out IsActive takes the parent's activity (GREEN).
\* InheritParent FALSE: a left-out IsActive always activates the new version.
\* CountCopy says whether copying IsActive counts as an explicit write.
\* ValidateStored TRUE: the default is applied before validation.
\* ValidateStored FALSE: validation checks the patch as written, and the
\*   default is applied afterwards.
\* DeactivateParent TRUE: an active new version switches its parent off (GREEN).
\* MaxVersion bounds how many versions the model derives.

VARIABLES active, selected, next, refusedOmit, lostCopy
\* lostCopy records an accepted copy whose true flag was discarded.
\* active is the set of versions marked active.
\* selected is the version the collection name resolves to.
\* next is the number the next derived version gets; versions are 1..next-1.
\* refusedOmit records that a patch leaving IsActive out was refused.

vars == <<active, selected, next, refusedOmit, lostCopy>>
\* The whole state, for TLA+'s stuttering steps.

Writes == {"omit", "true", "false", "copy"}
\* The ways a patch can treat the new version's IsActive.

Init == /\ active = {2}
        \* Only version 2 is active.
        /\ selected = 2
        \* The name selects version 2.
        /\ next = 3
        \* Versions 1 and 2 exist; the next one is 3.
        /\ refusedOmit = FALSE
        /\ lostCopy = FALSE  \* No copy has been made yet.
        \* Nothing has been refused yet.
\* The start: an inactive version 1 and an active, selected version 2.

Default(p) == IF InheritParent THEN p \in active ELSE TRUE
\* The activity a left-out IsActive gives the new version of parent p.

Written(p, w) == CASE w = "omit" -> p \in active
                 \* the patched document still carries the parent's flag
                   [] w = "false" -> FALSE
                 \* an explicit false
                   [] OTHER -> TRUE
                 \* an explicit true, or a true copied from an active version
\* The IsActive the patched document carries, before any default.

Counted(w) == w \in {"true", "false"} \/ (w = "copy" /\ CountCopy)
\* Whether the code sees the operation as writing IsActive.

Applied(p, w) == IF Counted(w) THEN Written(p, w) ELSE Default(p)
\* The activity the store writes for the new version.

Seen(p, w) == IF ValidateStored THEN Applied(p, w) ELSE Written(p, w)
\* The activity validation checks for the new version.

\* Validation replaces the parent slot and sees any separate deactivation.
Proposed(p, w, drop) ==
  LET others == (active \ {p}) \ (IF drop THEN {selected} ELSE {})
  IN IF Seen(p, w) THEN others \cup {next} ELSE others  \* Count the replacement.

After(p, d, drop) ==
  LET base == IF d
              \* the new version is active
              THEN IF DeactivateParent THEN (active \ {p}) \cup {next}
                   \* it replaces its parent as active
                   ELSE active \cup {next}
                   \* the bug: the parent stays active too
              ELSE active
              \* an inactive new version changes nothing
  IN IF drop THEN base \ {selected} ELSE base
  \* the patch may also switch off the selected version
\* The active set after deriving from p with the new version's activity d.

Patch(p, w, drop) ==
  /\ next <= MaxVersion
  /\ (w = "copy" => active /= {})  \* Copy true only from an active source.
  /\ (drop => selected \in active /\ selected /= p)  \* A separate version is switched off.
  \* There is room to derive another version.
  /\ next' = next + 1
  \* The version number is spent either way.
  /\ IF Cardinality(Proposed(p, w, drop)) <= 1
     \* Only duplicate active versions are rejected.
     THEN /\ active' = After(p, Applied(p, w), drop)
          \* The store writes the activity it applies.
          /\ lostCopy' = (lostCopy \/ (w = "copy" /\ next \notin active'))  \* Check the stored flag.
          /\ selected' = IF active' = {} THEN 0 ELSE IF next \in active' THEN next ELSE selected
          \* The name moves to the new version when it is active.
          /\ refusedOmit' = refusedOmit
          \* Nothing was refused.
     ELSE /\ UNCHANGED <<active, selected, lostCopy>>
          \* A refused patch stores nothing.
          /\ refusedOmit' = (refusedOmit \/ (w = "omit" /\ ~drop))
          \* Record a refused patch that only left IsActive out.
\* Derive a new version from parent p, treating IsActive as w.

Next == \E p \in 1..(next - 1), w \in Writes, drop \in BOOLEAN : Patch(p, w, drop)
\* Any existing version can be patched in any of the ways.

Spec == Init /\ [][Next]_vars
\* The specification is the initial state followed by patches or stuttering.

\* The name selects at most one active version; zero means no selection.
INV_OneActive == active = (IF selected = 0 THEN {} ELSE {selected})

\* A copied true flag survives storage even when its parent was inactive.
INV_CopyStored == ~lostCopy

INV_OmittedAccepted == ~refusedOmit
\* The invariant promises that a patch leaving IsActive out is never refused.
=============================================================================
