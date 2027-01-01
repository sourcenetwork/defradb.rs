----------------------------- MODULE BlobClaim -----------------------------
\* The story, in plain words.
\*
\* Who acts: a writer, the owner of a document, and a sweep. The owner's
\* document holds a large value. The writer has not uploaded that value. It
\* makes a document of its own that only names the value by its hash. This is
\* allowed when the writer may read the owner's document.
\*
\* The writer finds the owner's document, checks that it may read it, and
\* commits. At any moment the owner may take the permission away or purge the
\* document, and the sweep may remove a value nobody names.
\*
\* The writer may also have uploaded the value once, and the sweep has removed
\* that upload since. The sweep removes the upload's list first and the record
\* of it a moment later, so the writer can meet a record that leads nowhere.
\*
\* What must never happen: the writer's document gets a value the writer could
\* not read when it was stored (OnlyReadable), or names a value that is gone
\* (ClaimedIsStored), or the writer is turned away by an old record although it
\* may read a document that holds the value (NotTurnedAway). What must happen:
\* the writer gets an answer (Answered).
\*
\* Code it models: crates/database/db/src/write/blob_source.rs find (Check) and
\* confirm (Commit), and crates/database/db/src/write/piece_sweep.rs
\* DB::sweep_list (Sweep) and DB::stale (Tidy). crates/database/db/src/write/
\* blob_claim.rs uploads looks at the record first (Check). The code also keeps a sweep from the value while it
\* copies it. The model leaves that out: the two promises hold without it.

\* The guards. Each RED configuration turns one off.
CONSTANTS
  AskFirst,          \* a writer that may not read the document is refused
  ValidateAccess,    \* the commit fails when the permission has changed
  ValidateSource,    \* the commit fails when the document is gone
  PassOldRecord      \* a record whose list is gone counts as no record

VARIABLES
  allowed,  \* the writer may read the owner's document
  source,   \* the owner's document is stored and names the value
  stored,   \* the value is stored
  phase,    \* how far the writer is
  sawRight, \* the permission the check saw
  fair,     \* the writer could read the value when its document was stored
  record,   \* a record of the writer's own upload is left, its list is gone
  turned    \* the writer was refused although it could read the document

\* Every variable.
vars == <<allowed, source, stored, phase, sawRight, fair, record, turned>>

\* Every variable holds what its comment says.
TypeOK ==
  /\ allowed \in BOOLEAN /\ source \in BOOLEAN /\ stored \in BOOLEAN
  /\ sawRight \in BOOLEAN /\ fair \in BOOLEAN
  /\ record \in BOOLEAN /\ turned \in BOOLEAN
  /\ phase \in {"start", "checked", "claimed", "refused"}

\* The owner's document holds the value. The writer may read it, or may not. It
\* may have an old record of its own, or none.
Init ==
  /\ allowed \in BOOLEAN /\ source = TRUE /\ stored = TRUE
  /\ phase = "start" /\ sawRight = FALSE /\ fair = TRUE
  /\ record \in BOOLEAN /\ turned = FALSE

\* The writer looks for a document that names the value and asks whether it may
\* read it. Without such a document it is refused. In the planted bug an old
\* record ends the search before any document is looked at. `turned` notes a
\* writer refused although the document was there and it could read it.
Check ==
  /\ phase = "start"
  /\ phase' = IF source /\ (allowed \/ ~AskFirst) /\ (record => PassOldRecord)
                THEN "checked" ELSE "refused"
  /\ turned' = (source /\ allowed /\ phase' = "refused")
  /\ sawRight' = allowed
  /\ UNCHANGED <<allowed, source, stored, fair, record>>

\* Something the check read has changed since, and the commit looks at it.
Changed ==
  \/ ValidateAccess /\ sawRight /= allowed
  \/ ValidateSource /\ ~source

\* The writer's document is stored and names the value from now on. When what
\* the check read has changed, the writer is refused and stores nothing.
Commit ==
  /\ phase = "checked"
  /\ IF Changed
       THEN phase' = "refused" /\ UNCHANGED fair
       ELSE phase' = "claimed" /\ fair' = allowed
  /\ UNCHANGED <<allowed, source, stored, sawRight, record, turned>>

\* The owner takes the permission away.
Revoke ==
  /\ allowed /\ allowed' = FALSE
  /\ UNCHANGED <<source, stored, phase, sawRight, fair, record, turned>>

\* The owner's document is purged, and with it what named the value.
Purge ==
  /\ source /\ source' = FALSE
  /\ UNCHANGED <<allowed, stored, phase, sawRight, fair, record, turned>>

\* The sweep removes the value once no document names it. PieceSweep.tla shows
\* that it decides and deletes as if at once.
Sweep ==
  /\ stored /\ ~source /\ phase /= "claimed"
  /\ stored' = FALSE
  /\ UNCHANGED <<allowed, source, phase, sawRight, fair, record, turned>>

\* The sweep removes the record of an upload whose list is gone.
Tidy ==
  /\ record /\ record' = FALSE
  /\ UNCHANGED <<allowed, source, stored, phase, sawRight, fair, turned>>

\* One step of anybody.
Next == Check \/ Commit \/ Revoke \/ Purge \/ Sweep \/ Tidy

\* Every run starts at Init and takes steps of Next. The writer does not stop.
Spec == Init /\ [][Next]_vars /\ WF_vars(Check \/ Commit)

\* A value was given only to a writer that could read it at that moment.
OnlyReadable == phase = "claimed" => fair

\* The value the writer's document names is stored.
ClaimedIsStored == phase = "claimed" => stored

\* An old record never turns away a writer that may read the document.
NotTurnedAway == ~turned

\* The writer gets an answer in the end.
Answered == <>(phase \in {"claimed", "refused"})
=============================================================================
