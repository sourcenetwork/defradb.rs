---- MODULE ViewMaintenanceWrite ----
\* The story: two books by one author are members of one group of a view
\* keyed by author. Two writers edit them at the same time: different books,
\* or different fields of one book, or now and then the same field of the
\* same book. Each write runs in a transaction that regolith validates when
\* it commits: a key the transaction read with a validated read that another
\* transaction has changed since makes it abort, and it runs again. Each
\* write also appends a note to the view's owed log, a blind append that
\* reads nothing. Meanwhile the drain re-runs the group: it reads the group
\* head key with a validated read, reads the books on its snapshot without
\* validating them, writes the new group version, and removes the notes it
\* took (a blind delete).
\*
\* Who acts: two writers, the drain.
\*
\* What must never happen: a source write aborts because of view state (the
\* group head key or the owed log), so adding a view never raises the
\* conflict rate of its sources; two writes to different books, or to
\* different fields of one book, conflict; the drain aborts because of a
\* source write (a later write leaves a note of its own, so the drain needs
\* no validated read of the sources); a view of All scope, which changes only
\* on refresh, is owed anything.
\*
\* ViewMaintenance.tla is the drain's correctness; this model is only about
\* who conflicts with whom.
\*
\* Code it models (the view's notes are planned, see #3647 "When maintenance runs"):
\*   crates/database/db/src/owed/note.rs     owe (the blind append in the write's transaction)
\*   crates/database/db/src/owed/page.rs     run_page (the drain's page, applied in its own
\*                                           transaction)
\*   planned: crates/database/db/src/view/maintain/ (the view owed kind: the targets are the
\*            stored views over the collection that are not All scope; one transaction per
\*            group with a validated read of the group head key).
EXTENDS Naturals, FiniteSets

CONSTANTS
  MaxAttempts,            \* how many attempts each writer and the drain may make
  MaintainInWrite,        \* TRUE (bug): the write maintains the group itself, reading its head key
  LogRead,                \* TRUE (bug): appending a note reads the log, validated
  DrainValidatesSources,  \* TRUE (bug): the drain validates its reads of the books
  NoteAllScope            \* TRUE (bug): the write also owes a note to an All-scope view

\* A document part, the unit regolith validates a part read against: two
\* books by one author (d1, d2), each with two fields (f1, f2). Keys are all
\* strings so TLC can compare them.
Parts == {"d1.f1", "d1.f2", "d2.f1", "d2.f2"}
\* Every key: the parts, the group head key, the owed log.
Keys == Parts \cup {"gh", "log"}
\* The two writers.
Writers == {"w1", "w2"}

\* Each constant takes one of its values.
ASSUME MaxAttempts \in Nat /\ MaxAttempts >= 1
ASSUME {MaintainInWrite, LogRead, DrainValidatesSources, NoteAllScope} \subseteq BOOLEAN

VARIABLES
  ver,      \* each key's version: it moves whenever a transaction writes the key
  wst,      \* each writer: "idle", "open" (read its snapshot) or "done"
  wpart,    \* the part each writer's open attempt edits
  wread,    \* the keys each writer's open attempt read validated
  wsnap,    \* the versions those keys had when it read them
  wtries,   \* attempts each writer has begun
  dst,      \* the drain: "idle" or "open"
  dread,    \* the keys the drain's open attempt read validated
  dsnap,    \* the versions those keys had when it read them
  dtaken,   \* the notes the drain's open attempt took
  dtries,   \* attempts the drain has begun
  owed,     \* notes owed to the stored view
  allOwed,  \* notes owed to the All-scope view
  aborts    \* every abort so far: [who, key] (who aborted, on which key)

\* Every variable, for stuttering.
vars == <<ver, wst, wpart, wread, wsnap, wtries, dst, dread, dsnap, dtaken,
          dtries, owed, allOwed, aborts>>

\* The keys whose version moved since a snapshot was taken.
Moved(read, snap) == {k \in read : ver[k] /= snap[k]}

\* Nothing has happened.
Init ==
  /\ ver = [k \in Keys |-> 0]                     \* every key at its first version
  /\ wst = [w \in Writers |-> "idle"]             \* the writers wait
  /\ wpart = [w \in Writers |-> "d1.f1"]   \* a placeholder part
  /\ wread = [w \in Writers |-> {}]               \* nothing read
  /\ wsnap = [w \in Writers |-> [k \in Keys |-> 0]]   \* no snapshot
  /\ wtries = [w \in Writers |-> 0]               \* no attempt yet
  /\ dst = "idle" /\ dread = {}                   \* the drain waits
  /\ dsnap = [k \in Keys |-> 0] /\ dtaken = 0     \* with no snapshot and no notes
  /\ dtries = 0                                   \* no attempt yet
  /\ owed = 0 /\ allOwed = 0                      \* nothing owed
  /\ aborts = {}                                  \* no abort

\* A writer begins an attempt to edit part p. It reads p validated (a part
\* read), and with the bugs the group head key or the owed log too.
WBegin(w, p) ==
  /\ wst[w] = "idle" /\ wtries[w] < MaxAttempts   \* it has an attempt left
  /\ LET read == {p} \cup (IF MaintainInWrite THEN {"gh"} ELSE {})
                     \cup (IF LogRead THEN {"log"} ELSE {})
     IN /\ wread' = [wread EXCEPT ![w] = read]    \* what it validates
        /\ wsnap' = [wsnap EXCEPT ![w] = [k \in Keys |-> ver[k]]]   \* at these versions
  /\ wpart' = [wpart EXCEPT ![w] = p]             \* the part it edits
  /\ wst' = [wst EXCEPT ![w] = "open"]            \* the attempt is open
  /\ wtries' = [wtries EXCEPT ![w] = @ + 1]       \* counted
  /\ UNCHANGED <<ver, dst, dread, dsnap, dtaken, dtries, owed, allOwed, aborts>>

\* A writer's attempt commits if nothing it read moved: it writes its part,
\* appends its note (the log moves), and with the bug writes the group head
\* key. Otherwise it aborts, recording why, and may run again.
WCommit(w) ==
  /\ wst[w] = "open"                              \* an open attempt
  /\ LET bad == Moved(wread[w], wsnap[w])         \* what it read that moved
         wrote == {wpart[w], "log"} \cup (IF MaintainInWrite THEN {"gh"} ELSE {})
     IN IF bad = {}
        THEN /\ ver' = [k \in Keys |-> IF k \in wrote THEN ver[k] + 1 ELSE ver[k]]   \* its writes
             /\ owed' = owed + 1                  \* one note for the stored view
             /\ allOwed' = IF NoteAllScope THEN allOwed + 1 ELSE allOwed   \* the bug's note
             /\ wst' = [wst EXCEPT ![w] = "done"] \* the write is done
             /\ UNCHANGED aborts
        ELSE /\ aborts' = aborts \cup {[who |-> "write", key |-> k] : k \in bad}   \* why
             /\ wst' = [wst EXCEPT ![w] = "idle"] \* it may run again
             /\ UNCHANGED <<ver, owed, allOwed>>
  /\ UNCHANGED <<wpart, wread, wsnap, wtries, dst, dread, dsnap, dtaken, dtries>>

\* The drain begins an attempt: it takes the notes owed now, reads the group
\* head key validated, and the books on its snapshot (validated with the bug).
DBegin ==
  /\ dst = "idle" /\ dtries < MaxAttempts /\ owed > 0   \* work owed, an attempt left
  /\ dread' = {"gh"} \cup (IF DrainValidatesSources THEN Parts ELSE {})   \* what it validates
  /\ dsnap' = [k \in Keys |-> ver[k]]             \* at these versions
  /\ dtaken' = owed                               \* the notes in its page
  /\ dst' = "open"                                \* the attempt is open
  /\ dtries' = dtries + 1                         \* counted
  /\ UNCHANGED <<ver, wst, wpart, wread, wsnap, wtries, owed, allOwed, aborts>>

\* The drain's attempt commits if nothing it read moved: a new group version
\* (the head key moves) and the removal of its notes (the log moves).
\* Otherwise it aborts, recording why, and may run again.
DCommit ==
  /\ dst = "open"                                 \* an open attempt
  /\ LET bad == Moved(dread, dsnap)               \* what it read that moved
     IN IF bad = {}
        THEN /\ ver' = [k \in Keys |-> IF k \in {"gh", "log"} THEN ver[k] + 1 ELSE ver[k]]
             /\ owed' = owed - dtaken             \* its notes are drained
             /\ UNCHANGED aborts
        ELSE /\ aborts' = aborts \cup {[who |-> "drain", key |-> k] : k \in bad}   \* why
             /\ UNCHANGED <<ver, owed>>
  /\ dst' = "idle"                                \* the attempt is over
  /\ UNCHANGED <<wst, wpart, wread, wsnap, wtries, dread, dsnap, dtaken, dtries, allOwed>>

\* Any one step happens next.
Next ==
  \/ \E w \in Writers, p \in Parts : WBegin(w, p)
  \/ \E w \in Writers : WCommit(w)
  \/ DBegin
  \/ DCommit

\* Start in Init and take any steps.
Spec == Init /\ [][Next]_vars

\* A source write only ever aborts on a document part, never on the group
\* head key or the owed log: view state never makes a source write conflict.
INV_WriteNeverConflictsOnView ==
  \A a \in aborts : a.who = "write" => a.key \in Parts

\* A write's abort is always on the very part it edits, so writes to
\* different books, or to different fields of one book, never conflict.
INV_WritesConflictOnlyOnSamePart ==
  \A a \in aborts : a.who = "write" => \E w \in Writers : a.key = wpart[w]

\* The drain never aborts because of a source write.
INV_DrainNeverConflictsWithWrites ==
  \A a \in aborts : a.who = "drain" => a.key \notin Parts

\* A view of All scope is never owed anything: its gauge stays at zero.
INV_AllScopeOwesNothing == allOwed = 0
====
