----------------------------- MODULE PieceSweep -----------------------------
\* The story, in plain words.
\*
\* Who acts: two writers, each storing a large value, and a sweep that removes
\* the pieces nothing uses. A value is a list and the pieces it names. Both
\* writers may store the same value, or two values that share a piece.
\*
\* A writer stores its pieces first, then the list, and last the version that
\* names the list. A piece that is already here is not stored again. So for a
\* while a writer counts on pieces that no version names yet. It leaves records
\* saying so, called holds, and a hold counts while its writer is running.
\*
\* One of the two writers writes a document that keeps no history. It has no
\* version: its value is named only by what the document holds now. Below, that
\* counts as its version, and replacing the value or deleting the document
\* drops it. The sweep finds it by asking the document itself.
\*
\* The sweep looks at the records, decides, and deletes. The world may change
\* between its look and its delete. The storage engine notices when something
\* the sweep looked at has changed, and then the sweep deletes nothing.
\*
\* What must never happen: a kept version names a list or a piece that is gone
\* (KeptVersionsRead); a kept version's piece is not counted as used, so the
\* next sweep would take it (KeptPiecesCounted). What must happen: once no
\* version is kept and no writer runs, everything is removed (AllIsRemoved).
\*
\* Code it models: crates/engine/storage/src/stores/piece_store.rs
\* PieceStore::write_cut, and crates/database/db/src/write/piece_sweep.rs
\* DB::list_is_used and DB::document_holds.
EXTENDS FiniteSets

\* The guards. Each RED configuration turns one off.
CONSTANTS
  HoldWithPut,     \* a hold is written in the commit that puts or skips the piece
  HoldRootFirst,   \* a writer holds its list before it counts the list's pieces
  ValidateScan,    \* a delete fails when the records it looked at have changed
  AliveAfterScan,  \* the sweep asks who is running after it looked at the holds
  ForgetDead,      \* a hold of a writer that stopped counts for nothing
  AskDocuments     \* the sweep asks a document what it holds now

\* The two writers and the two values. Both values contain the one piece.
Writers == {"w1", "w2"}
Values == {"v1", "v2"}

\* The writers whose documents keep their history. The other one's does not.
WithHistory == {"w1"}

VARIABLES
  valueOf,   \* which value each writer stores
  phase,     \* how far each writer is
  alive,     \* the writers that are running
  found,     \* whether each writer's last look found the thing already stored
  piece,     \* the shared piece is stored
  list,      \* the values whose list is stored
  counted,   \* the values recorded as using the piece
  holdPiece, \* the writers whose hold on the piece is stored
  holdList,  \* the writers whose hold on their list is stored
  named,     \* the writers whose version is stored and kept
  sweep,     \* how far the sweep is: "idle", "half" or "ready"
  target,    \* what the sweep wants to delete: its kind and, for a list, the value
  sawUse,    \* the versions or values the sweep saw using its target
  sawHold,   \* the holds the sweep saw on its target
  sawAlive   \* the writers the sweep saw running

\* Every variable, and the ones of the writers and of the sweep.
vars == <<valueOf, phase, alive, found, piece, list, counted, holdPiece,
          holdList, named, sweep, target, sawUse, sawHold, sawAlive>>
sweeping == <<sweep, target, sawUse, sawHold, sawAlive>>

\* What the sweep may delete: a list, the record that a value uses the piece,
\* or the piece.
Targets == {<<"list", v>> : v \in Values} \cup {<<"count", v>> : v \in Values}
           \cup {<<"piece", "v1">>}

\* Every variable holds what its comment says.
TypeOK ==
  /\ valueOf \in [Writers -> Values]
  /\ phase \in [Writers -> {"new", "start", "looked", "stored", "held", "counted",
                            "lookedList", "listed", "done"}]
  /\ alive \subseteq Writers
  /\ found \in [Writers -> BOOLEAN]
  /\ piece \in BOOLEAN
  /\ list \subseteq Values /\ counted \subseteq Values
  /\ holdPiece \subseteq Writers /\ holdList \subseteq Writers
  /\ named \subseteq Writers
  /\ sweep \in {"idle", "half", "ready"}
  /\ target \in Targets
  /\ sawUse \subseteq (Writers \cup Values)
  /\ sawHold \subseteq Writers /\ sawAlive \subseteq Writers

\* Nothing is stored, no writer has begun, and the sweep rests.
Init ==
  /\ valueOf \in [Writers -> Values]
  /\ phase = [w \in Writers |-> "new"] /\ alive = {}
  /\ found = [w \in Writers |-> FALSE]
  /\ piece = FALSE /\ list = {} /\ counted = {}
  /\ holdPiece = {} /\ holdList = {} /\ named = {}
  /\ sweep = "idle" /\ target = <<"piece", "v1">>
  /\ sawUse = {} /\ sawHold = {} /\ sawAlive = {}

\* Writer `w` goes from phase `from` to phase `to`.
Step(w, from, to) ==
  /\ w \in alive /\ phase[w] = from
  /\ phase' = [phase EXCEPT ![w] = to]

\* A writer begins. It runs from here on, before it writes any hold.
Start(w) ==
  /\ phase[w] = "new"
  /\ phase' = [phase EXCEPT ![w] = "start"] /\ alive' = alive \cup {w}
  /\ UNCHANGED <<valueOf, found, piece, list, counted, holdPiece, holdList,
                 named, sweeping>>

\* The writer looks whether the piece is stored already.
LookPiece(w) ==
  /\ Step(w, "start", "looked")
  /\ found' = [found EXCEPT ![w] = piece]
  /\ UNCHANGED <<valueOf, alive, piece, list, counted, holdPiece, holdList,
                 named, sweeping>>

\* The writer commits. It stores the piece if its look found none. If the look
\* found one and it is gone by now, the engine refuses the commit and the
\* writer looks again. That check exists only because the hold is written in
\* the same commit: a commit that writes nothing is not checked.
PutPiece(w) ==
  /\ IF found[w] /\ ~piece /\ HoldWithPut
       THEN Step(w, "looked", "start") /\ UNCHANGED <<piece, holdPiece>>
       ELSE /\ Step(w, "looked", "stored")
            /\ piece' = (piece \/ ~found[w])
            /\ holdPiece' = holdPiece \cup {w}
  /\ UNCHANGED <<valueOf, alive, found, list, counted, holdList, named,
                 sweeping>>

\* The writer holds its list, before it is stored.
HoldList(w) ==
  /\ Step(w, "stored", "held")
  /\ holdList' = IF HoldRootFirst THEN holdList \cup {w} ELSE holdList
  /\ UNCHANGED <<valueOf, alive, found, piece, list, counted, holdPiece, named,
                 sweeping>>

\* The writer records that its value uses the piece.
Count(w) ==
  /\ Step(w, "held", "counted")
  /\ counted' = counted \cup {valueOf[w]}
  /\ UNCHANGED <<valueOf, alive, found, piece, list, holdPiece, holdList,
                 named, sweeping>>

\* The writer looks whether its list is stored already.
LookList(w) ==
  /\ Step(w, "counted", "lookedList")
  /\ found' = [found EXCEPT ![w] = valueOf[w] \in list]
  /\ UNCHANGED <<valueOf, alive, piece, list, counted, holdPiece, holdList,
                 named, sweeping>>

\* The writer commits its list, with a hold, as it did the piece.
PutList(w) ==
  /\ IF found[w] /\ valueOf[w] \notin list
       THEN Step(w, "lookedList", "counted") /\ UNCHANGED <<list, holdList>>
       ELSE /\ Step(w, "lookedList", "listed")
            /\ list' = list \cup {valueOf[w]}
            /\ holdList' = holdList \cup {w}
  /\ UNCHANGED <<valueOf, alive, found, piece, counted, holdPiece, named,
                 sweeping>>

\* The version that names the list is stored.
Name(w) ==
  /\ Step(w, "listed", "done")
  /\ named' = named \cup {w}
  /\ UNCHANGED <<valueOf, alive, found, piece, list, counted, holdPiece,
                 holdList, sweeping>>

\* The writer ends: it is done, it was aborted, or the node stopped.
Stop(w) ==
  /\ w \in alive
  /\ alive' = alive \ {w}
  /\ phase' = [phase EXCEPT ![w] = "done"]
  /\ UNCHANGED <<valueOf, found, piece, list, counted, holdPiece, holdList,
                 named, sweeping>>

\* A prune or a purge removes the version.
Drop(w) ==
  /\ w \in named /\ w \notin alive
  /\ named' = named \ {w}
  /\ UNCHANGED <<valueOf, phase, alive, found, piece, list, counted, holdPiece,
                 holdList, sweeping>>

\* Target `t` is stored, so there is something to delete. The record that a
\* value uses the piece goes only after the value's list.
Stored(t) ==
  CASE t[1] = "list" -> t[2] \in list
    [] t[1] = "count" -> t[2] \in counted /\ t[2] \notin list
    [] t[1] = "piece" -> piece

\* The uses the sweep can find. A document without history is found only by
\* asking it.
Seen == IF AskDocuments THEN named ELSE named \cap WithHistory

\* What uses target `t` now: the versions naming a list, or the values that
\* count on the piece.
UseOf(t) == IF t[1] = "piece" THEN counted
            ELSE {w \in Seen : valueOf[w] = t[2]}

\* The holds on target `t` that are stored now.
HoldOf(t) == IF t[1] = "piece" THEN holdPiece
             ELSE {w \in holdList : valueOf[w] = t[2]}

\* The sweep reads the records of its target, or reads who is running.
Scan(t) == sawUse' = UseOf(t) /\ sawHold' = HoldOf(t) /\ UNCHANGED sawAlive
Ask == sawAlive' = alive /\ UNCHANGED <<sawUse, sawHold>>

\* The sweep picks a target and does the first of its two reads.
Begin(t) ==
  /\ sweep = "idle" /\ Stored(t)
  /\ sweep' = "half" /\ target' = t
  /\ IF AliveAfterScan THEN Scan(t) ELSE Ask
  /\ UNCHANGED <<valueOf, phase, alive, found, piece, list, counted, holdPiece,
                 holdList, named>>

\* The sweep does the second read.
Judge ==
  /\ sweep = "half" /\ sweep' = "ready"
  /\ IF AliveAfterScan THEN Ask ELSE Scan(target)
  /\ UNCHANGED <<valueOf, phase, alive, found, piece, list, counted, holdPiece,
                 holdList, named, target>>

\* What the sweep saw lets it delete: nothing uses the target, and nobody who
\* is running holds it.
Unused ==
  /\ sawUse = {}
  /\ IF ForgetDead THEN sawHold \cap sawAlive = {} ELSE sawHold = {}

\* The records are still what the sweep saw, and the target is still there.
Unchanged ==
  UseOf(target) = sawUse /\ HoldOf(target) = sawHold /\ Stored(target)

\* The sweep deletes its target, or leaves it. It looks afresh the next time.
Finish ==
  /\ sweep = "ready" /\ sweep' = "idle"
  /\ sawUse' = {} /\ sawHold' = {} /\ sawAlive' = {}
  /\ IF Unused /\ (Unchanged \/ ~ValidateScan)
       THEN /\ piece' = (piece /\ target[1] /= "piece")
            /\ list' = IF target[1] = "list" THEN list \ {target[2]} ELSE list
            /\ counted' = IF target[1] = "count" THEN counted \ {target[2]}
                          ELSE counted
       ELSE UNCHANGED <<piece, list, counted>>
  /\ UNCHANGED <<valueOf, phase, alive, found, holdPiece, holdList, named,
                 target>>

\* One step of a writer.
Write(w) ==
  \/ Start(w) \/ LookPiece(w) \/ PutPiece(w) \/ HoldList(w) \/ Count(w)
  \/ LookList(w) \/ PutList(w) \/ Name(w) \/ Stop(w)

\* One step of anybody.
Next ==
  \/ \E w \in Writers : Write(w) \/ Drop(w)
  \/ \E t \in Targets : Begin(t)
  \/ Judge \/ Finish

\* Every run starts at Init and takes steps of Next. The sweep keeps running,
\* and it gets to every target in the end.
Spec ==
  /\ Init /\ [][Next]_vars
  /\ WF_vars(Judge) /\ WF_vars(Finish)
  /\ \A t \in Targets : SF_vars(Begin(t))

\* A kept version finds its list and its piece.
KeptVersionsRead ==
  \A w \in named : valueOf[w] \in list /\ piece

\* A kept version's value is recorded as using the piece.
KeptPiecesCounted == \A w \in named : valueOf[w] \in counted

\* Every writer has ended and no version is kept.
Quiet == (\A w \in Writers : phase[w] = "done") /\ alive = {} /\ named = {}

\* Once it is quiet, the lists, the records and the piece all go.
AllIsRemoved == Quiet ~> (~piece /\ list = {} /\ counted = {})
=============================================================================
