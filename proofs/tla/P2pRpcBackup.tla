---- MODULE P2pRpcBackup ----
\* The story. A peer can have a node export its blocks to it, and import a file
\* into it, on one stream each. The file travels in pieces and ends with an End
\* message, so a file that was cut is not mistaken for a whole one. This story is
\* about the streams: when each ends, and what it leaves behind. (What a backup
\* holds, and how an import resumes, are BackupSnapshot's and BackupRestoreResume's.)
\*
\* What can happen: the export's pieces are written one at a time; the caller
\* sends the import's pieces and its End; either stream is cut or its caller
\* leaves at any moment; the import's core refuses what it was given (it is not a
\* backup) while the caller is still sending; the operator switches node access
\* control (NAC) off.
\*
\* What must never happen:
\*   - a cut import is recorded as a finished one: only the End records it;
\*   - a cut export is taken for a whole one: only the End makes it whole;
\*   - a refused import is read to its End before its caller is told, so a caller
\*     that is still sending keeps sending to a node that has stopped;
\*   - an export whose caller left, or an import that ended, still holds the
\*     snapshot or the place it took;
\*   - a piece is written or taken, or an import recorded, after NAC went off: a stream
\*     whose work is always ready (a sender that never stalls, a page the core
\*     has ready) is not allowed to keep its ending from being seen.
\*
\* Built in the P2P adapter (#4910). Where each step is:
\*   Write, End, Cut, Leave, NacEnd
\*           crates/surfaces/p2p-adapter/src/rpc/stream/backup_pump.rs export: what
\*           ends the stream (NAC, the token, the node stopping) is polled before the
\*           core's next page, before each part of a piece and before the End, and the
\*           caller's half closing is raced against the wait for the core; a piece is
\*           written whole or the stream is dropped
\*   Take, Stop, Tell
\*           the same file, pump: what ends the stream and the core's upload ending
\*           (BackupUpload::stopped) are polled before the caller's next piece, and
\*           the push of a piece is raced against them
\*   Record  BackupUpload::finish, reached only from the caller's End message, after
\*           one more look at what ends the stream
\*   Hear    crates/surfaces/p2p-adapter/src/rpc/stream/backup_client.rs upload:
\*           the caller's pieces are raced against the target's reply, and once its
\*           End is handed over the reply is its answer
\* A stream's end by its token or the node stopping is a Cut or a NacEnd here.
EXTENDS Naturals

\* "None" for the design; otherwise the one guard a RED config breaks:
\*   RecordOnCut  an import whose stream closed after its last piece is recorded
\*   CutIsEnd     an export whose stream closed is taken for a whole file
\*   ReadOnToEnd  an import the core refused is read on to its End before the caller is told
\*   LeaveKeeps   an export whose caller left keeps its snapshot until its next write
\*   WorkFirst    work that is ready is done before the ending is looked at, so an
\*                ending never gets its turn while a sender or a page is ready
CONSTANT Bug
ASSUME Bug \in {"None", "RecordOnCut", "CutIsEnd", "ReadOnToEnd", "LeaveKeeps", "WorkFirst"}

N == 2   \* a file of two pieces

VARIABLES
  xSt,        \* the export: "open", "done" (its End was written) or "ended" (cut, left, or NAC went off)
  xHeld,      \* whether the export still holds its snapshot
  xGot,       \* the pieces written to the caller
  xEnd,       \* whether the caller read the export's End
  xTook,      \* whether the caller took the file for a whole one
  iSt,        \* the import: "open", "done" (recorded) or "ended"
  iHeld,      \* whether the import still holds its place and its upload
  iSent,      \* the pieces the caller sent
  iEndSent,   \* whether the caller sent the End
  iGot,       \* the pieces the core took
  iEnd,       \* whether the target read the End
  iStop,      \* whether the core refused the import
  iStopEarly, \* whether it refused with a piece still to be taken
  iTold,      \* whether the target wrote its refusal
  iHeard,     \* whether the caller read it
  iCut,       \* whether the stream is cut
  iRecorded,  \* whether the import was recorded as finished
  iNacAt,     \* whether NAC was on when it was recorded
  nacOn,      \* whether NAC is on now
  late        \* whether a piece was written after NAC went off

\* All of them, for steps that change nothing.
vars == <<xSt, xHeld, xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd,
          iStop, iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* Both streams are open, allowed, and have done nothing.
Init ==
  /\ xSt = "open" /\ xHeld = TRUE        \* the export holds its snapshot
  /\ xGot = 0 /\ xEnd = FALSE            \* no piece written, no End
  /\ xTook = FALSE                       \* nothing taken for whole
  /\ iSt = "open" /\ iHeld = TRUE        \* the import holds its place and upload
  /\ iSent = 0 /\ iEndSent = FALSE       \* nothing sent
  /\ iGot = 0 /\ iEnd = FALSE            \* nothing taken, no End read
  /\ iStop = FALSE /\ iStopEarly = FALSE \* the core refused nothing
  /\ iTold = FALSE /\ iHeard = FALSE     \* nobody told
  /\ iCut = FALSE                        \* the stream is whole
  /\ iRecorded = FALSE /\ iNacAt = TRUE  \* nothing recorded without NAC
  /\ nacOn = TRUE                        \* NAC is on
  /\ late = FALSE                        \* nothing written after it went off

\* Whether a stream may go on: NAC is on, or ready work is done first (RED).
Served == nacOn \/ Bug = "WorkFirst"

\* The export writes the next piece to its caller.
XWrite ==
  /\ xSt = "open" /\ xGot < N                                       \* going, pieces left
  /\ Served                                                         \* NAC asked before the write (RED: work first)
  /\ xGot' = xGot + 1                                               \* one more piece
  /\ late' = (late \/ ~nacOn)                                       \* a write after NAC went off is remembered
  /\ UNCHANGED <<xSt, xHeld, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn>>

\* The export writes its End, and lets go of its snapshot.
XEnd ==
  /\ xSt = "open" /\ xGot = N /\ Served                             \* every piece written, still served
  /\ xSt' = "done" /\ xEnd' = TRUE /\ xHeld' = FALSE                \* whole, and nothing held
  /\ UNCHANGED <<xGot, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The export's stream is cut: its writes fail, the task drops the snapshot.
XCut ==
  /\ xSt = "open"                                                   \* going
  /\ xSt' = "ended" /\ xHeld' = FALSE                               \* ended, nothing held
  /\ UNCHANGED <<xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The caller leaves the export: the target reads that while it waits for the
\* core, and drops the export at once; its worker lets go of the snapshot at
\* its next step, modelled as this one (RED: not before its next write).
XLeave ==
  /\ xSt = "open"                                                   \* going
  /\ xSt' = "ended"                                                 \* ended
  /\ xHeld' = (IF Bug = "LeaveKeeps" THEN xHeld ELSE FALSE)         \* released (RED: kept)
  /\ UNCHANGED <<xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The target sees NAC off, ahead of the export's next piece (RED: after it, and only
\* if no piece is ready): it refuses and drops everything.
XNacEnd ==
  /\ xSt = "open" /\ ~nacOn                                         \* NAC off, and the ending is looked at
  /\ xSt' = "ended" /\ xHeld' = FALSE                               \* ended, nothing held
  /\ UNCHANGED <<xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The caller takes what it read as a whole file: only after the End (RED: or a closed stream).
XTake ==
  /\ ~xTook /\ (xEnd \/ (Bug = "CutIsEnd" /\ xSt = "ended"))        \* the End was read (RED: or it closed)
  /\ xTook' = TRUE                                                  \* whole
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, iSt, iHeld, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The caller sends the next piece, unless it was told to stop or the stream is cut.
ISend ==
  /\ ~iHeard /\ ~iCut /\ iSent < N                                  \* not told, connected, pieces left
  /\ iSent' = iSent + 1                                             \* sent
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSt, iHeld, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The caller sends the End after its last piece.
IEndSend ==
  /\ ~iHeard /\ ~iCut /\ iSent = N /\ ~iEndSent                     \* not told, connected, all pieces sent
  /\ iEndSent' = TRUE                                               \* the file is complete
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSt, iHeld, iSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The target takes a piece to the core, which is still running, while NAC is on.
ITake ==
  /\ iSt = "open" /\ iGot < iSent                                   \* going, a piece waits
  /\ (~iStop \/ Bug = "ReadOnToEnd")                                \* the core runs (RED: its refusal is not looked at)
  /\ Served                                                         \* NAC asked before the piece is taken (RED: work first)
  /\ iGot' = iGot + 1                                               \* taken
  /\ late' = (late \/ ~nacOn)                                       \* a take after NAC went off is remembered
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iEnd, iStop,
                 iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, nacOn>>

\* The core refuses the import, whatever the caller is doing.
IStop ==
  /\ iSt = "open" /\ ~iStop                                         \* going, not yet refused
  /\ iStop' = TRUE                                                  \* refused
  /\ iStopEarly' = (iStopEarly \/ iGot < N)                         \* with a piece still to be taken
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd,
                 iTold, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The target tells the caller at once and ends (RED: only once it has read the End).
ITell ==
  /\ iSt = "open" /\ iStop /\ Bug # "ReadOnToEnd"                   \* refused, and the target looks at that
  /\ iSt' = "ended" /\ iHeld' = FALSE /\ iTold' = TRUE              \* ended, told, nothing held
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The caller, still sending, reads the target's refusal and stops.
IHear ==
  /\ iTold /\ ~iHeard                                               \* told, not yet read
  /\ iHeard' = TRUE                                                 \* read
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iTold, iCut, iRecorded, iNacAt, nacOn, late>>

\* The target reads the End and looks at what ends the stream once more. The import
\* is recorded only if it still runs, the core did not refuse it, and NAC is on.
\* Otherwise it ends with the refusal.
IEndTake ==
  /\ iSt = "open" /\ iEndSent /\ iGot = N /\ ~iEnd                  \* every piece taken, the End waits
  /\ iEnd' = TRUE                                                   \* read
  /\ LET ok == ~iStop /\ Served                                     \* recorded only if nothing stopped it
     IN /\ iSt' = IF ok THEN "done" ELSE "ended"                    \* recorded, or ended
        /\ iHeld' = FALSE                                           \* nothing held either way
        /\ iTold' = ~ok                                             \* a refusal is told
        /\ iRecorded' = ok                                          \* recorded by the End alone
        /\ iNacAt' = IF ok THEN nacOn ELSE iNacAt                   \* whether NAC was on then
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSent, iEndSent, iGot, iStop, iStopEarly,
                 iHeard, iCut, nacOn, late>>

\* The import's stream is cut, or its caller leaves: the task stops and settles
\* what it can; nothing is recorded (RED: a closed stream after the last piece is an End).
ICut ==
  /\ iSt = "open"                                                   \* going
  /\ iSt' = "ended" /\ iHeld' = FALSE /\ iCut' = TRUE               \* ended, nothing held, no more sending
  /\ iRecorded' = (iRecorded \/ (Bug = "RecordOnCut" /\ iGot = N))  \* recorded only in RED
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSent, iEndSent, iGot, iEnd, iStop, iStopEarly,
                 iTold, iHeard, iNacAt, nacOn, late>>

\* The target sees NAC off, ahead of the caller's next piece: it tells the caller and ends.
INacEnd ==
  /\ iSt = "open" /\ ~nacOn                                         \* NAC off, and the ending is looked at
  /\ iSt' = "ended" /\ iHeld' = FALSE /\ iTold' = TRUE              \* ended, told, nothing held
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSent, iEndSent, iGot, iEnd, iStop,
                 iStopEarly, iHeard, iCut, iRecorded, iNacAt, nacOn, late>>

\* The operator switches NAC off.
SwitchOff ==
  /\ nacOn /\ nacOn' = FALSE                                        \* once
  /\ UNCHANGED <<xSt, xHeld, xGot, xEnd, xTook, iSt, iHeld, iSent, iEndSent, iGot, iEnd,
                 iStop, iStopEarly, iTold, iHeard, iCut, iRecorded, iNacAt, late>>

\* Any one step.
Next == \/ XWrite \/ XEnd \/ XCut \/ XLeave \/ XNacEnd \/ XTake
        \/ ISend \/ IEndSend \/ ITake \/ IStop \/ ITell \/ IHear \/ IEndTake \/ ICut \/ INacEnd
        \/ SwitchOff
\* Safety only.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ xSt \in {"open", "done", "ended"} /\ iSt \in {"open", "done", "ended"}      \* known states
  /\ xGot \in 0..N /\ iSent \in 0..N /\ iGot \in 0..N                            \* piece counts
  /\ {xHeld, xEnd, xTook, iHeld, iEndSent, iEnd, iStop, iStopEarly, iTold, iHeard,
      iCut, iRecorded, iNacAt, nacOn, late} \subseteq BOOLEAN                    \* true or false

\* Only the End records an import: a cut one is never a finished one.
INV_RecordedAfterEnd == iRecorded => (iEnd /\ iGot = N)

\* Only the End makes an export whole: a cut one is never taken for a whole one.
INV_WholeIsWhole == xTook => xEnd

\* An import refused while a piece was still to come is never read to its End:
\* its caller is told, and stops.
INV_TellsBeforeEnd == iStopEarly => ~iEnd

\* An export that ended, or an import that ended, holds nothing: not the
\* snapshot, not the place.
INV_EndedHoldsNothing == /\ (xSt # "open" => ~xHeld) /\ (iSt # "open" => ~iHeld)

\* No piece is written after NAC went off, and no import is recorded after it.
INV_NoWorkAfterOff == ~late /\ (iRecorded => iNacAt)
====
