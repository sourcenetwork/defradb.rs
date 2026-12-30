---- MODULE BackupRestoreCarriedLock ----
\* The story, in plain words.
\*
\* A node administrator imported a block backup H into a first node, and the
\* upload stopped before H's relationships: the owned document H created
\* there awaits its owner under H, readable by nobody. The administrator then
\* exports that node into a file E and imports E into a second, fresh node.
\* E holds the document's blocks but no owner for it, since the first node
\* has none. Without more, E's import creates the document, finds no owner
\* for it in E, and opens it once E's relationships are stored: the document
\* the backup H gives an owner becomes public on the second node.
\*
\* The fix: E carries the lock. The export writes, after its relationships,
\* an `awaited` record naming H's header. E's import, once it has created
\* the document and before it takes its own marks away, writes the record
\* again under H, with H's created marks holding the value of the mark E's
\* import wrote: the caller whose import created the document here. The
\* document stays closed after E's import ends; the same caller's import of
\* H on the second node counts the document as its own, stores its owner
\* and takes H's record away, and the owner reads it.
\*
\* Who acts: E's import on the second node, by Creator, which may stop
\* before it carries the lock or before it releases its own marks; H's
\* import there afterwards, by HCaller; and any identity, which may query
\* the node at any moment.
\*
\* What must never happen:
\*   1. anyone reads the document before its owner lands on the second node
\*      (INV_NeverWider): the stranger, the would-be owner and anonymous
\*      identities alike, since with no owner and a record nobody reads;
\*   2. a document the second node held before E's import is closed by a
\*      carried record (INV_HeldKeepsAccess);
\*   3. H's import by the caller who created the document here, after E's
\*      import ended, ends without the owner, or with a record left
\*      (INV_OwnerOnFinish).
\*
\* Each guard has a RED config that shows the failure without it:
\*   - CarryLock = FALSE: the export drops the lock (INV_NeverWider);
\*   - CarryLate = TRUE: E's import releases its own marks before it writes
\*     the carried one (INV_NeverWider);
\*   - CarryHeld = TRUE: the import carries a record onto a document it did
\*     not create (INV_HeldKeepsAccess);
\*   - CarryMarks = FALSE: the record is carried without H's created marks,
\*     so H's import finds the document held and skips its owner
\*     (INV_OwnerOnFinish).
\*
\* Not modelled, argued in the code instead: the export side (the first
\* node's records are read from the export snapshot, car_export/run.rs
\* write_awaited) is one step here, the file E; a document E's import
\* stopped on before carrying stays closed under E's own mark, as
\* BackupRestorePrivate.tla shows; a carried record naming another genesis
\* than the one E's import created the document from refuses the import
\* (awaited.rs carry, BackupError::AwaitedGenesis), and so does one on what
\* another caller's import created (BackupError::ForeignAwaited), whose
\* release would otherwise open it; one on an object the importing node
\* holds an owner for is not carried, since it needs no lock and no other
\* file may add to it; a purge between E's carry and E's release, with
\* another run of E creating the document again, leaves E's record kept
\* and the file unrecorded (awaited.rs release), as for a purge in
\* BackupRestorePrivate.tla; a later file of E's chain that no longer
\* carries the lock leaves it, so the object stays closed until the
\* holder's import; a record must name its object's collection's policy;
\* an older importer refuses E outright, since E is written at format
\* major 2.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_export/run.rs write, write_awaited;
\*   crates/database/db/src/backup/car_import/restore.rs Restore::record,
\*     Restore::flush_carried (in Restore::drain, before the release in
\*     Restore::end);
\*   crates/database/db/src/backup/car_import/awaited.rs carry, release;
\*   crates/database/db/src/backup/car_import/state.rs mark,
\*     store_relationships.
EXTENDS TLC

CONSTANTS
  Creator,    \* the caller of E's import on the second node
  HCaller,    \* the caller of H's import there
  Held,       \* the second node held the document before E's import
  CarryLock,  \* guard: E holds the awaited record
  CarryLate,  \* RED when TRUE: carried after E's release
  CarryHeld,  \* RED when TRUE: carried onto a document E did not create
  CarryMarks  \* guard: H's created marks are carried with the record

VARIABLES
  phaseE,   \* "idle", "created", "carried", "released", "done", "stopped"
  phaseH,   \* "waiting", "idle", "owned", "skipped", "refused", "done"
  created,  \* the document is on the second node
  awaited,  \* the files whose record the document carries there
  marks,    \* file -> the caller value of its created mark, or "none"
  owner     \* the document's owner relationship is stored there

vars == <<phaseE, phaseH, created, awaited, marks, owner>>

Files == {"E", "H"}
Callers == {Creator, HCaller}

TypeOK ==
  /\ phaseE \in {"idle", "created", "carried", "released", "done", "stopped"}
  /\ phaseH \in {"waiting", "idle", "owned", "skipped", "refused", "done"}
  /\ created \in BOOLEAN
  /\ awaited \subseteq Files
  /\ marks \in [Files -> Callers \cup {"none"}]
  /\ owner \in BOOLEAN

Init ==
  /\ phaseE = "idle"
  /\ phaseH = "waiting"
  /\ created = Held
  /\ awaited = {}
  /\ marks = [f \in Files |-> "none"]
  /\ owner = FALSE

\* E's import merges the document: it creates it, marked under E, unless the
\* node held it.
CreateE ==
  /\ phaseE = "idle"
  /\ phaseE' = "created"
  /\ IF Held
       THEN UNCHANGED <<created, awaited, marks>>
       ELSE /\ created' = TRUE
            /\ awaited' = awaited \cup {"E"}
            /\ marks' = [marks EXCEPT !["E"] = Creator]
  /\ UNCHANGED <<phaseH, owner>>

\* Writes the carried record under H, on a document E's import created
\* (awaited.rs carry): H's marks take the value of E's, written only if
\* absent.
Carry ==
  IF CarryLock /\ (marks["E"] # "none" \/ CarryHeld)
    THEN /\ awaited' = awaited \cup {"H"}
         /\ marks' = IF CarryMarks /\ marks["H"] = "none"
                       THEN [marks EXCEPT !["H"] = marks["E"]]
                       ELSE marks
    ELSE UNCHANGED <<awaited, marks>>

CarryE ==
  /\ phaseE = "created"
  /\ ~CarryLate
  /\ Carry
  /\ phaseE' = "carried"
  /\ UNCHANGED <<phaseH, created, owner>>

\* E holds no owner for the document, so its release takes E's record away.
ReleaseE ==
  /\ phaseE = IF CarryLate THEN "created" ELSE "carried"
  /\ awaited' = awaited \ {"E"}
  /\ phaseE' = IF CarryLate THEN "released" ELSE "done"
  /\ UNCHANGED <<phaseH, created, marks, owner>>

LateCarryE ==
  /\ phaseE = "released"
  /\ Carry
  /\ phaseE' = "done"
  /\ UNCHANGED <<phaseH, created, owner>>

StopE ==
  /\ phaseE \in {"created", "carried"}
  /\ phaseE' = "stopped"
  /\ UNCHANGED <<phaseH, created, awaited, marks, owner>>

\* H's import starts once E's has ended.
StartH ==
  /\ phaseH = "waiting"
  /\ phaseE \in {"done", "stopped"}
  /\ phaseH' = "idle"
  /\ UNCHANGED <<phaseE, created, awaited, marks, owner>>

\* H's owner relationship (state.rs mark, store_relationships): stored on a
\* document H's marks give the caller, refused on one they give another,
\* and skipped on one H never marked, which the node counts as held.
OwnerH ==
  /\ phaseH = "idle"
  /\ phaseH' = CASE marks["H"] = HCaller -> "owned"
                 [] marks["H"] = "none" -> "skipped"
                 [] OTHER -> "refused"
  /\ owner' = (marks["H"] = HCaller)
  /\ UNCHANGED <<phaseE, created, awaited, marks>>

\* H holds the document's owner, so its release takes H's record away only
\* once the node holds that owner too (awaited.rs release).
ReleaseH ==
  /\ phaseH \in {"owned", "skipped"}
  /\ awaited' = IF owner THEN awaited \ {"H"} ELSE awaited
  /\ phaseH' = "done"
  /\ UNCHANGED <<phaseE, created, marks, owner>>

Next ==
  \/ CreateE \/ CarryE \/ ReleaseE \/ LateCarryE \/ StopE
  \/ StartH \/ OwnerH \/ ReleaseH

Spec ==
  /\ Init
  /\ [][Next]_vars
  /\ WF_vars(CreateE) /\ WF_vars(CarryE) /\ WF_vars(ReleaseE)
  /\ WF_vars(LateCarryE) /\ WF_vars(StartH) /\ WF_vars(OwnerH)
  /\ WF_vars(ReleaseH)

\* With no owner, a document nobody holds a record on is public: everyone
\* reads it. With an owner, only the owner does.
PublicWithNoOwner == created /\ ~owner /\ awaited = {}

INV_NeverWider == ~Held => ~PublicWithNoOwner

INV_HeldKeepsAccess == Held => awaited = {}

INV_OwnerOnFinish ==
  (~Held /\ HCaller = Creator /\ phaseE = "done" /\ phaseH = "done")
    => (owner /\ awaited = {})

PROP_Ends == <>(phaseH \in {"done", "refused"})
====
