---- MODULE ScanDocIds ----
\* A reader asks for IDs in a collection with one live and one deleted row.
\* The scan must not open a stream or walk a buffer for an empty list.
\* Otherwise each returned row must have the requested ID and its real marker.
\* Rust: crates/engine/query/src/plan/scan.rs with_doc_ids, init, next
\* Rust: crates/engine/query/src/runner/plan.rs build_plan

\* Each RED run changes one decision; GREEN makes none of those changes.
CONSTANT Fault
\* The caller picks an argument, a deletion policy, and a source of candidates.
VARIABLES argument, showDeleted, buffered
\* The scan tracks its phase, whether it opened storage, work left and output.
VARIABLES phase, opened, pending, result

\* IDs identify the two documents independently of their returned markers.
Ids == {"John", "Andy"}
\* An empty variable and an empty literal reach the same setter.
Empty == {"literalEmpty", "variableEmpty"}
\* Omission and literal null do not call the setter.
Absent == {"omitted", "null"}
\* The setter keeps even a zero-length list. The two empty inputs share it.
Scope == IF argument \in Empty THEN IF Fault = "DropEmpty" THEN Ids ELSE {}  \* Losing the list lets every ID through.
         ELSE IF argument \in Absent THEN IF Fault = "RestrictAbsent" THEN {} ELSE Ids  \* Missing lists allow every ID.
         ELSE {argument}  \* A singleton names one document.

\* Every run begins before the scan touches either source.
Init == /\ argument \in Empty \cup Absent \cup Ids  \* Try each of the six input forms.
        /\ showDeleted \in BOOLEAN  \* Ask for live rows alone or include deleted ones.
        /\ buffered \in BOOLEAN  \* Try both a buffer and a storage stream.
        /\ phase = "start"  \* Initialization is still due.
        /\ opened = FALSE  \* No storage stream exists yet.
        /\ pending = {}  \* No row is scheduled.
        /\ result = {}  \* No row has been returned.

\* An explicit empty restriction starts at the end, even for preloaded rows.
Start == /\ phase = "start"  \* The scan may initialize only once.
         \* RED can delay rejection until the first pull, or stop a singleton too.
         /\ LET skip == (Scope = {} /\ Fault # "ReadEmpty")  \* Normally stop only for zero IDs.
                         \/ (Fault = "StopSingleton" /\ argument \in Ids)  \* RED also stops at one ID.
            IN /\ opened' = (~buffered /\ ~skip)  \* Only a non-skipped stream needs storage.
               /\ pending' = IF skip THEN {} ELSE Ids  \* A skipped source has no candidates.
         /\ phase' = "read"  \* The caller can now pull rows.
         /\ UNCHANGED <<argument, showDeleted, buffered, result>>  \* Setup neither changes the request nor emits rows.

\* Either source supplies one row at a time. Only Andy has been deleted.
Read(id) == /\ phase = "read" /\ id \in pending  \* Pick one unread candidate.
            /\ pending' = pending \ {id}  \* Even a rejected candidate leaves the queue.
            \* Visibility and ID membership must both hold before emission.
            /\ LET deleted == id = "Andy"  \* Read the actual marker before deciding eligibility.
                   \* A live-only point lookup would miss a requested deleted row.
                   visible == ~deleted \/ (showDeleted /\ Fault # "HideDeleted")  \* Live rows pass both modes.
                              \/ Fault = "ShowHidden"  \* RED admits deletions even in live-only mode.
                   matches == id \in Scope \/ Fault = "IgnoreIds"  \* RED skips the membership test.
                   \* A forced marker corrupts either deleted or live rows.
                   marker == (deleted /\ Fault # "LoseMarker") \/ Fault = "MarkLive"  \* Preserve the marker unless a fault forces its value.
               IN result' = IF visible /\ matches  \* Neither test can replace the other.
                            THEN result \cup {<<id, marker>>} ELSE result  \* Retain previous rows on either outcome.
            /\ UNCHANGED <<argument, showDeleted, buffered, phase, opened>>  \* Reading never opens another source.

\* Once no candidates remain, repeated pulls leave the answer unchanged.
Next == Start \/ (\E id \in Ids : Read(id))  \* Initialize or consume one candidate.
        \/ (phase = "read" /\ pending = {} /\ UNCHANGED  \* Only a finished scan may stay still.
            <<argument, showDeleted, buffered, phase, opened, pending, result>>)  \* Preserve the final state.

\* The scan is complete once no more rows can be pulled.
Done == phase = "read" /\ pending = {}
\* Only showDeleted makes Andy visible; never change either marker.
Visible == IF showDeleted THEN {<<"John", FALSE>>, <<"Andy", TRUE>>}  \* Both documents are visible.
           ELSE {<<"John", FALSE>>}  \* Only the live document remains.

\* Empty lists must avoid opening storage, not just discard the rows later.
NoEmptyStream == argument \in Empty /\ ~buffered => ~opened
\* A preloaded scan must start at the end rather than walk its rows.
NoEmptyWalk == argument \in Empty /\ buffered => pending = {}
\* With deletions enabled, the literal must still exclude even the live row.
LiteralEmpty == argument = "literalEmpty" /\ showDeleted /\ ~buffered => result = {}
\* The same deleted-inclusive stream must stay empty for a variable.
VariableEmpty == argument = "variableEmpty" /\ showDeleted /\ ~buffered => result = {}
\* Both kinds of empty request stay empty under every source and visibility.
EmptyReturnsNothing == argument \in Empty => result = {}
\* Omitted IDs must leave the full visible collection available.
OmittedRows == Done /\ argument = "omitted" => result = Visible
\* Literal null must also leave the full visible collection available.
NullRows == Done /\ argument = "null" => result = Visible
\* A singleton admits no unrelated document, even if both are visible.
OnlyRequested == argument \in Ids => \A row \in result : row[1] = argument
\* A live singleton must survive the empty-list check.
LiveSingleton == Done /\ argument = "John" => <<"John", FALSE>> \in result
\* Showing deletions must not lose a requested deleted singleton.
DeletedSingleton == Done /\ argument = "Andy" /\ showDeleted => <<"Andy", TRUE>> \in result
\* Live-only requests cannot return the deleted row.
HideTombstones == ~showDeleted => \A row \in result : row[1] # "Andy"
\* A returned row's marker distinguishes the deleted row from the live one.
AccurateMarkers == \A row \in result : row[2] = (row[1] = "Andy")
====
