---- MODULE EmbedderStreamOpen ----
\* The story. An application opens one of its stream protocols on a peer
\* and retries when the open fails as busy. Opening a stream takes tasks on
\* the opener's endpoint: the opener task, then a pump for each half. The
\* endpoint has room for only so many tasks, so an attempt may find room for
\* its opener task and none for its pumps, and is refused busy. Once a stream
\* opens, the opener's protocol deadline bounds how long it waits for a
\* silent peer: when the deadline passes, the opener's pumps reset the stream
\* and the serving handler observes that reset. A peer that never answers
\* therefore cannot hold the opener past the protocol's deadline. This model
\* is the opener's side only; where the serving handler runs, and what happens
\* when it cannot start, is the serving side's, in EmbedderStream.
\*
\* What can happen: the application makes attempts, each finding room for its
\* pumps or not, until one opens or the attempts run out. An opened stream
\* arms its deadline timer (unless the bug leaves it out) and time passes.
\* The stream may finish on its own first, which drops the timer. The peer's
\* handler may hit its own deadline and reset the stream; that reset can sit
\* behind data the opener has not read yet. Or the handler replies in full and
\* ends its half cleanly while the opener's own half stays open, which keeps
\* the stream running. The peer's reset, once the opener's pump meets it,
\* waits in the reader's queue until the application reads. The last part of a reply and its end may not fit in that queue, and
\* then stay with the pump until the application reads. The opener's timer
\* fires at the deadline, at most a scheduling margin late, and only after that
\* does the reset go out on the wire, as a separate step.
\*
\* What must never happen: an attempt refused busy delivers its request, so
\* the peer runs a handler for a request whose opener heard "busy" and
\* retried, and the handler runs twice for one request; an opener waits past
\* its protocol deadline for a silent peer; the deadline timeout never resets
\* the stream on the wire, so the serving handler is never told; a reset the
\* peer already sent is reported as the opener's own deadline instead, by the
\* reads or by the writes; a reply that arrived whole reads as cut by the
\* deadline, its last part lost or not; or that whole reply hides
\* the deadline from the opener's writes, which the deadline did cut.
\*
\* Code this models:
\*   crates/database/pinc/src/stream_open.rs open_protocol_stream (Opens and
\*     Refused: the pumps are placed in one task before the request is
\*     written through the bridge; Opens arms the deadline sleep after the
\*     stream opened; FinishEarly: the pumps end first and the select drops
\*     the sleep; DeadlineFires: the sleep wins, OpenerEnd::time_out runs and
\*     the StreamCancel fires);
\*   crates/database/pinc/src/protocol_stream.rs bridge_opener, OpenerEnd,
\*     pump_recv, take_held, pump_send, ProtocolRecvStream::next_chunk,
\*     ProtocolRecvStream::ended,
\*     ProtocolSendStream::pump_ended (PeerResets: a peer reset waiting
\*     behind unread data; DeadlineFires reports it ahead of
\*     Error::StreamDeadline; HandsReset: pump_recv records the reset with
\*     OpenerEnd::peer_reset, then queues it for the reader; PeerEnds with
\*     held: pump_recv waits for room in the queue with the reply's last
\*     chunk; ReaderCatchesUp: the reader makes that room; DeadlineFires
\*     with held: take_held gathers what the pump and the stream still hold
\*     and the reader gets it from next_chunk; PeerEnds: pump_recv, or
\*     take_held at the deadline, reads the peer's clean end and marks it with OpenerEnd::reply_ended, which only
\*     ProtocolRecvStream::ended consults; WireReset: the pumps stop and reset the stream
\*     after the cancel fired).

EXTENDS Naturals

CONSTANTS
  Attempts,       \* how many times the application tries to open the stream
  OpenMode,       \* "SpawnFirst": pumps are placed, then the request written; "WriteFirst": the old order
  DeadlineMode,   \* "Opener": the opener arms its protocol deadline; "None": the opener waits forever
  Deadline,       \* how many ticks after opening the opener's deadline fires
  Margin,         \* how many ticks late the runtime may run the deadline timer
  ResetMode,      \* "Reset": the timeout resets the stream on the wire; "None": the bug forgets to
  EndMode,        \* "PeerFirst": a peer reset already received is reported; "DeadlineFirst": the bug hides it
  ReplyMode,      \* "ReadsOnly": a whole reply spares the reads alone; "Forgotten": the bug spares nothing; "BothHalves": the bug spares the writes too
  RecordMode,     \* "AtRead": the pump records a peer reset before it queues it; "AtCancel": the bug records only one still unqueued at the deadline
  TailMode        \* "HandedOn": what the pump still holds at the deadline reaches the reader; "Dropped": the bug throws it away

VARIABLES
  tried,          \* attempts made so far
  done,           \* whether some attempt opened the stream
  delivered,      \* how many copies of the request reached the peer
  busy,           \* how many attempts the opener heard refused busy
  ticks,          \* time passed since the stream opened
  armed,          \* whether the opener's deadline timer is armed
  finished,       \* whether the stream's pumps ended on their own
  peerReset,      \* whether the peer's own reset has reached the opener
  handed,         \* whether the pump has put that reset in the reader's queue
  replied,        \* whether the peer's clean end has reached the opener, its own half still open
  held,           \* whether the pump still holds the reply's last part, the reader's queue being full
  timedOut,       \* whether the opener's protocol deadline fired
  peerSawReset,   \* whether the serving handler observed the opener's reset
  result,         \* what the opener has reported: once the stream ended, what its reads say
  writeResult     \* what the opener's writes say once the deadline fired

\* All the variables, for stuttering steps.
vars == <<tried, done, delivered, busy, ticks, armed, finished, peerReset,
          handed, replied, held, timedOut, peerSawReset, result, writeResult>>

\* The latest tick the model lets time reach: past the margin, so a missing
\* timer shows.
MaxTick == Deadline + Margin + 1

\* Nothing has happened yet.
Init == /\ tried = 0
        \* no attempt opened the stream
        /\ done = FALSE
        \* the peer has no request
        /\ delivered = 0
        \* no attempt was refused
        /\ busy = 0
        \* no time has passed on an open stream
        /\ ticks = 0
        \* no timer is armed
        /\ armed = FALSE
        \* no stream has finished
        /\ finished = FALSE
        \* the peer has not reset anything
        /\ peerReset = FALSE
        \* no reset is queued
        /\ handed = FALSE
        \* the peer has not ended a reply
        /\ replied = FALSE
        \* the pump holds nothing back
        /\ held = FALSE
        \* the opener's deadline has not fired
        /\ timedOut = FALSE
        \* the peer has not observed a reset
        /\ peerSawReset = FALSE
        \* the opener is still waiting
        /\ result = "waiting"
        \* no write was cut
        /\ writeResult = "open"

\* An attempt finds room for its pumps: the request is written once, the
\* stream opens, and the deadline timer is armed from that moment.
Opens == /\ ~done
         \* attempts are left
         /\ tried < Attempts
         \* one more attempt
         /\ tried' = tried + 1
         \* the stream is open
         /\ done' = TRUE
         \* its request reaches the peer
         /\ delivered' = delivered + 1
         \* no refusal
         /\ busy' = busy
         \* the clock starts at zero once the stream is open
         /\ ticks' = 0
         \* the timer is armed unless the bug leaves it out
         /\ armed' = (DeadlineMode = "Opener")
         \* the opener reports the opened stream
         /\ result' = "open"
         \* nothing has ended yet
         /\ UNCHANGED <<finished, peerReset, handed, replied, held, timedOut, peerSawReset, writeResult>>

\* An attempt finds no room for its pumps and is refused busy. The guard:
\* with the pumps placed first, nothing was written; in the old order the
\* request was already on the wire.
Refused == /\ ~done
           \* attempts are left
           /\ tried < Attempts
           \* one more attempt
           /\ tried' = tried + 1
           \* the opener hears busy
           /\ busy' = busy + 1
           \* the request reached the peer only if it was written first
           /\ delivered' = IF OpenMode = "WriteFirst" THEN delivered + 1 ELSE delivered
           \* the stream did not open
           /\ done' = done
           \* the refusal touches no stream state
           /\ UNCHANGED <<ticks, armed, finished, peerReset, handed, replied, held, timedOut,
                          peerSawReset, result, writeResult>>

\* Time passes on a stream still running. An armed timer fires at most a
\* margin late, so time cannot pass that point while the timer has not run;
\* without a timer nothing holds time back.
Tick == /\ done
        \* the stream is still running
        /\ ~finished /\ ~timedOut
        \* an armed timer has not been overrun
        /\ armed => ticks < Deadline + Margin
        \* keep the state space finite
        /\ ticks < MaxTick
        \* one tick passes
        /\ ticks' = ticks + 1
        \* nothing else changes
        /\ UNCHANGED <<tried, done, delivered, busy, armed, finished, peerReset,
                       handed, replied, held, timedOut, peerSawReset, result, writeResult>>

\* The stream ends on its own before the deadline: both pumps return and the
\* select drops the timer, which then never fires.
FinishEarly == /\ done
               \* still running
               /\ ~finished /\ ~timedOut
               \* the pumps are done
               /\ finished' = TRUE
               \* the dropped timer is disarmed
               /\ armed' = FALSE
               \* the opener reads the end
               /\ result' = IF peerReset THEN "peer-reset" ELSE "ended"
               \* nothing else changes
               /\ UNCHANGED <<tried, done, delivered, busy, ticks, peerReset,
                              handed, replied, held, timedOut, peerSawReset, writeResult>>

\* The peer's handler hits its own deadline and resets the stream. The reset
\* reaches the opener, maybe behind data it has not read yet.
PeerResets == /\ done
              \* still running, only one reset, and none after a clean end
              /\ ~finished /\ ~timedOut /\ ~peerReset /\ ~replied
              \* the reset is held by the opener's stream
              /\ peerReset' = TRUE
              \* nothing else changes
              /\ UNCHANGED <<tried, done, delivered, busy, ticks, armed, finished,
                             handed, replied, held, timedOut, peerSawReset, result, writeResult>>

\* The opener's pump meets the peer's reset and queues it for the reader, who
\* may not read for a while. The stream keeps running for its other half.
HandsReset == /\ peerReset
              \* once only, on a running stream
              /\ ~handed /\ ~finished /\ ~timedOut
              \* the reset is in the reader's queue
              /\ handed' = TRUE
              \* nothing else changes
              /\ UNCHANGED <<tried, done, delivered, busy, ticks, armed, finished,
                             peerReset, replied, held, timedOut, peerSawReset,
                             result, writeResult>>

\* The reader takes something from its full queue, and the pump puts the
\* reply's last part in the room that made.
ReaderCatchesUp == /\ held
                   \* a running stream
                   /\ ~finished /\ ~timedOut
                   \* the pump holds nothing back any more
                   /\ held' = FALSE
                   \* nothing else changes
                   /\ UNCHANGED <<tried, done, delivered, busy, ticks, armed, finished,
                                  peerReset, handed, replied, timedOut, peerSawReset,
                                  result, writeResult>>

\* The peer's handler replies in full and ends its half cleanly. The opener has
\* not finished its own half, so the stream keeps running and its timer stays
\* armed.
PeerEnds == /\ done
            \* still running, and the peer has not ended it either way yet
            /\ ~finished /\ ~timedOut /\ ~peerReset /\ ~replied
            \* the clean end is held for the reader
            /\ replied' = TRUE
            \* its last part fits in the reader's queue or stays with the pump
            /\ held' \in BOOLEAN
            \* nothing else changes
            /\ UNCHANGED <<tried, done, delivered, busy, ticks, armed, finished,
                           peerReset, handed, timedOut, peerSawReset, result, writeResult>>

\* The opener's armed timer fires at or after the deadline. It marks the
\* stream timed out; what the opener then reports is a reset the peer already
\* sent if there is one, or the deadline. Its reads report neither when the
\* whole reply arrived first: they end cleanly, while its writes still report
\* the deadline. The wire reset is a later step.
DeadlineFires == /\ done
                 \* a running stream with its timer armed
                 /\ armed /\ ~finished /\ ~timedOut
                 \* the deadline has passed
                 /\ ticks >= Deadline
                 \* the stream is marked timed out and the timer is spent
                 /\ timedOut' = TRUE
                 /\ armed' = FALSE
                 \* the guard: a peer reset already received wins over the deadline
                 \* and the second guard: a whole reply already received reads as one
                 /\ result' = IF peerReset /\ EndMode = "PeerFirst" THEN "peer-reset"
                              ELSE IF replied /\ ReplyMode # "Forgotten" /\ (held => TailMode = "HandedOn")
                                   THEN "ended"
                              ELSE "stream-deadline"
                 \* the third guard: that whole reply says nothing about the writes
                 \* and the fourth: a reset already queued for the reader still
                 \* counts for the writes, which the queue does not reach
                 /\ writeResult' = IF peerReset /\ EndMode = "PeerFirst"
                                      /\ (handed => RecordMode = "AtRead") THEN "peer-reset"
                                   ELSE IF replied /\ ReplyMode = "BothHalves" THEN "closed"
                                   ELSE "stream-deadline"
                 \* nothing else changes
                 /\ UNCHANGED <<tried, done, delivered, busy, ticks, finished,
                                peerReset, handed, replied, held, peerSawReset>>

\* After the timeout the pumps stop the receive half and reset the send half
\* on the wire, and the serving handler sees it. The bug never does this.
WireReset == /\ timedOut
             \* not done yet
             /\ ~peerSawReset
             \* the guard: the reset goes out
             /\ ResetMode = "Reset"
             \* the peer observes it
             /\ peerSawReset' = TRUE
             \* nothing else changes
             /\ UNCHANGED <<tried, done, delivered, busy, ticks, armed, finished,
                            peerReset, handed, replied, held, timedOut, result, writeResult>>

\* Every step the system can take.
Next == Opens \/ Refused \/ Tick \/ FinishEarly \/ PeerResets \/ HandsReset
        \/ PeerEnds \/ ReaderCatchesUp
        \/ DeadlineFires \/ WireReset

\* The whole behaviour. Time keeps passing, a timer that can fire does, and a
\* due wire reset goes out.
Spec == Init /\ [][Next]_vars /\ WF_vars(Tick) /\ WF_vars(DeadlineFires) /\ WF_vars(WireReset)

\* Every variable holds a value of its kind.
INV_TypeOK == /\ tried \in 0..Attempts
              \* opened or not
              /\ done \in BOOLEAN
              \* copies delivered
              /\ delivered \in 0..Attempts
              \* refusals heard
              /\ busy \in 0..Attempts
              \* time on an open stream
              /\ ticks \in 0..MaxTick
              \* flags
              /\ armed \in BOOLEAN
              /\ finished \in BOOLEAN
              /\ peerReset \in BOOLEAN
              /\ handed \in BOOLEAN
              /\ replied \in BOOLEAN
              /\ held \in BOOLEAN
              /\ timedOut \in BOOLEAN
              /\ peerSawReset \in BOOLEAN
              \* what the opener reported
              /\ result \in {"waiting", "open", "ended", "peer-reset", "stream-deadline"}
              \* what its writes reported
              /\ writeResult \in {"open", "closed", "peer-reset", "stream-deadline"}

\* An attempt refused busy delivers nothing: the peer has a request only for
\* the attempt that opened, so a retried open runs its handler once.
INV_BusyDeliversNothing == delivered = IF done THEN 1 ELSE 0

\* The opener never waits past its deadline and margin: a stream still
\* running that late has already timed out.
INV_OpenerBounded == (done /\ ~finished /\ ticks > Deadline + Margin) => timedOut

\* A peer reset that reached the opener before its deadline is what the
\* opener reports, by its reads and by its writes, never its own deadline.
INV_PeerResetWins == (result = "stream-deadline" \/ writeResult = "stream-deadline") => ~peerReset

\* A reply that arrived whole before the deadline reads as a whole reply after
\* it, never as one the deadline cut.
INV_WholeReplyReads == (replied /\ timedOut) => result = "ended"

\* The deadline cuts the opener's writes whether or not the reply arrived:
\* unless the peer had already reset the stream, they report the deadline.
INV_WritesReportDeadline == (timedOut /\ ~peerReset) => writeResult = "stream-deadline"

\* Every open stream ends: on its own or at the opener's deadline.
LIVE_OpenerEnds == done ~> (finished \/ timedOut)

\* A fired opener deadline eventually resets the stream on the wire, so the
\* serving handler sees it.
LIVE_TimeoutResetsWire == timedOut ~> peerSawReset
====
