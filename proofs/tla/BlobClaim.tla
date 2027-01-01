----------------------------- MODULE BlobClaim -----------------------------
\* The story, in plain words.
\*
\* Who acts: a writer, the owner of a document, and a sweep. The owner's
\* document holds a large value. The writer makes a document of its own that
\* only names the value by its hash. This is allowed when the writer may read
\* the owner's document.
\*
\* The writer finds the owner's document, checks that it may read it, and
\* commits. At any moment the owner may take the permission away or purge the
\* document, and the sweep may remove a value nobody names.
\*
\* The writer may also have uploaded the value once, and a record says so. It then
\* takes its own upload, and asks nobody. But the sweep may remove an upload
\* nobody names, at any moment: first the upload's list, and the record of it a
\* moment later. So the writer can meet a record that leads nowhere.
\*
\* What must never happen: the writer's document gets a value the writer could
\* not read when it was stored (OnlyReadable), or names a value that is gone
\* (ClaimedIsStored), or the writer is turned away by an old record although it
\* may read a document that holds the value (NotTurnedAway). What must happen:
\* the writer gets an answer (Answered).
\*
\* Code it models: crates/database/db/src/write/blob_source.rs find (Search) and
\* confirm (Commit), and crates/database/db/src/write/piece_sweep.rs
\* DB::sweep_list (Sweep, SweepUpload) and DB::stale (Tidy).
\* crates/database/db/src/write/blob_claim.rs claim_named looks at the record
\* first (Check) and take_upload takes the upload (Take). The code also keeps a
\* sweep from the document's value while it copies it. The model leaves that out:
\* the promises hold without it.

\* The guards. Each RED configuration turns one off.
CONSTANTS
  AskFirst,          \* a writer that may not read the document is refused
  ValidateAccess,    \* the commit fails when the permission has changed
  ValidateSource,    \* the commit fails when the document is gone
  PassOldRecord      \* a writer whose upload is gone looks for a document

VARIABLES
  allowed,  \* the writer may read the owner's document
  source,   \* the owner's document is stored and names the value
  stored,   \* the value is stored
  phase,    \* how far the writer is
  sawRight, \* the permission the check saw
  fair,     \* the writer could read the value when its document was stored
  record,   \* the record of the writer's own upload: "none", "listed" while its
            \* list is stored, and "bare" once the list is gone
  turned    \* the writer was refused although it could read the document

\* Every variable.
vars == <<allowed, source, stored, phase, sawRight, fair, record, turned>>

\* Every variable holds what its comment says.
TypeOK ==
  /\ allowed \in BOOLEAN /\ source \in BOOLEAN /\ stored \in BOOLEAN
  /\ sawRight \in BOOLEAN /\ fair \in BOOLEAN
  /\ record \in {"none", "listed", "bare"} /\ turned \in BOOLEAN
  /\ phase \in {"start", "own", "checked", "claimed", "kept", "refused"}

\* The owner's document holds the value. The writer may read it, or may not. It
\* may have uploaded the value itself, or not, and that upload may be gone.
Init ==
  /\ allowed \in BOOLEAN /\ source = TRUE /\ stored = TRUE
  /\ phase = "start" /\ sawRight = FALSE /\ fair = TRUE
  /\ record \in {"none", "listed", "bare"} /\ turned = FALSE

\* The writer looks for a document that names the value and asks whether it may
\* read it. Without such a document it is refused. `turned` notes a writer
\* refused although the document was there and it could read it.
Search ==
  /\ phase' = IF source /\ (allowed \/ ~AskFirst) THEN "checked" ELSE "refused"
  /\ turned' = (source /\ allowed /\ phase' = "refused")
  /\ sawRight' = allowed

\* The writer looks at the record of its own uploads. With a record it goes for
\* its upload, and without one it looks for a document.
Check ==
  /\ phase = "start"
  /\ IF record /= "none"
       THEN phase' = "own" /\ UNCHANGED <<turned, sawRight>>
       ELSE Search
  /\ UNCHANGED <<allowed, source, stored, fair, record>>

\* The writer takes its upload, which from then on is kept for its document. When
\* the upload is gone it looks for a document. In the planted bug it gives up.
Take ==
  /\ phase = "own"
  /\ CASE record = "listed" -> phase' = "kept" /\ UNCHANGED <<turned, sawRight>>
       [] record /= "listed" /\ PassOldRecord -> Search
       [] OTHER -> /\ phase' = "refused" /\ turned' = (source /\ allowed)
                   /\ UNCHANGED sawRight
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

\* The sweep removes the list of an upload nobody has taken.
SweepUpload ==
  /\ record = "listed" /\ phase /= "kept" /\ record' = "bare"
  /\ UNCHANGED <<allowed, source, stored, phase, sawRight, fair, turned>>

\* The sweep removes the record of an upload whose list is gone.
Tidy ==
  /\ record = "bare" /\ record' = "none"
  /\ UNCHANGED <<allowed, source, stored, phase, sawRight, fair, turned>>

\* One step of anybody.
Next ==
  Check \/ Take \/ Commit \/ Revoke \/ Purge \/ Sweep \/ SweepUpload \/ Tidy

\* Every run starts at Init and takes steps of Next. The writer does not stop.
Spec == Init /\ [][Next]_vars /\ WF_vars(Check \/ Take \/ Commit)

\* A value was given only to a writer that could read it at that moment.
OnlyReadable == phase = "claimed" => fair

\* The value the writer's document names is stored.
ClaimedIsStored == phase = "claimed" => stored

\* An upload that is gone never turns away a writer that may read the document.
NotTurnedAway == ~turned

\* The writer gets an answer in the end.
Answered == <>(phase \in {"claimed", "kept", "refused"})
=============================================================================
