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
\* waits while its peer is silent; time advances until the opener's deadline
\* fires, or forever when the deadline is missing.
\*
\* What must never happen: an attempt refused busy delivers its request, so
\* the peer runs a handler for a request whose opener heard "busy" and
\* retried, and the handler runs twice for one request; an opener waits past
\* its protocol deadline for a silent peer; or the deadline timeout fails to
\* reset the stream on the wire so the serving handler avoids the reset.
\*
\* Code this models:
\*   crates/database/pinc/src/stream_open.rs open_protocol_stream (Opens and
\*     Refused: the pumps are placed in one task before the request is
\*     written through the bridge; DeadlineFires: the opener's protocol
\*     deadline fires, marks the streams timed out and resets both halves);
\*   crates/database/pinc/src/protocol_stream.rs bridge, bridge_with_timeout,
\*     pump_send, ProtocolSendStream::run, ProtocolRecvStream::read
\*     (Ticks and DeadlineFires bound reads and writes and stop with
\*     Error::StreamDeadline).

EXTENDS Naturals

CONSTANTS
  Attempts,       \* how many times the application tries to open the stream
  OpenMode,       \* "SpawnFirst": pumps are placed, then the request written; "WriteFirst": the old order
  DeadlineMode,   \* "Opener": the opener applies its protocol deadline; "None": the opener waits forever
  Deadline,       \* how many ticks the opener may wait before its deadline fires
  ResetMode       \* "Reset": the deadline resets the stream on the wire; "None": the bug forgets to reset it

VARIABLES
  tried,          \* attempts made so far
  done,           \* whether some attempt opened the stream
  delivered,      \* how many copies of the request reached the peer
  busy,           \* how many attempts the opener heard refused busy
  ticks,          \* time passed since the stream opened
  timedOut,       \* whether the opener's protocol deadline fired
  peerSawReset,   \* whether the serving handler observed the opener's reset
  result          \* what the opener has reported: waiting, open or stream-deadline

\* All the variables, for stuttering steps.
vars == <<tried, done, delivered, busy, ticks, timedOut, peerSawReset, result>>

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
        \* the opener's deadline has not fired
        /\ timedOut = FALSE
        \* the peer has not observed a reset
        /\ peerSawReset = FALSE
        \* the opener is still waiting
        /\ result = "waiting"

\* An attempt finds room for its pumps: the request is written once and the
\* stream opens.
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
         \* the opened stream starts its deadline clock at zero
         /\ ticks' = 0
         \* the deadline has not fired
         /\ timedOut' = FALSE
         \* the peer has not observed a reset
         /\ peerSawReset' = FALSE
         \* the opener reports the opened stream
         /\ result' = "open"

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
           \* the refusal did not advance the stream's clock or deadline state
           /\ UNCHANGED <<ticks, timedOut, peerSawReset, result>>

\* Time passes on an open stream. With the opener deadline, time stops at the
\* deadline until the timeout action runs; in the buggy mode without an opener
\* deadline, time runs one tick past the deadline and the opener keeps waiting.
Tick == /\ done
        /\ ~timedOut
        \* with a deadline, time only advances up to it; without one, one past it is enough to expose the bug
        /\ (DeadlineMode = "None" \/ ticks < Deadline)
        /\ ticks < Deadline + 1
        /\ ticks' = ticks + 1
        /\ UNCHANGED <<tried, done, delivered, busy, timedOut, peerSawReset, result>>

\* The opener's protocol deadline fires. The guard applies when the protocol
\* deadline is enabled and enough time has passed; it marks the stream timed out
\* and resets the stream on the wire, which the peer observes.
DeadlineFires == /\ done
                 /\ ~timedOut
                 /\ DeadlineMode = "Opener"
                 /\ ticks >= Deadline
                 /\ timedOut' = TRUE
                 /\ peerSawReset' = (ResetMode = "Reset")
                 /\ result' = "stream-deadline"
                 /\ UNCHANGED <<tried, done, delivered, busy, ticks>>

\* Every step the system can take.
Next == Opens \/ Refused \/ Tick \/ DeadlineFires

\* The whole behaviour. A deadline action enabled forever on a quiet open
\* stream must eventually run, so the opener cannot wait forever in green.
Spec == Init /\ [][Next]_vars /\ WF_vars(DeadlineFires)

\* Every variable holds a value of its kind.
INV_TypeOK == /\ tried \in 0..Attempts
              \* opened or not
              /\ done \in BOOLEAN
              \* copies delivered
              /\ delivered \in 0..Attempts
              \* refusals heard
              /\ busy \in 0..Attempts
              \* time on an open stream, bounded one tick past the deadline so the red run is finite
              /\ ticks \in 0..Deadline + 1
              \* deadline fired or not
              /\ timedOut \in BOOLEAN
              \* peer saw the reset or not
              /\ peerSawReset \in BOOLEAN
              \* what the opener reported
              /\ result \in {"waiting", "open", "stream-deadline"}

\* An attempt refused busy delivers nothing: the peer has a request only for
\* the attempt that opened, so a retried open runs its handler once.
INV_BusyDeliversNothing == delivered = IF done THEN 1 ELSE 0

\* The opener never waits past its protocol deadline: once it is open, either
\* the deadline has not passed or the timeout has already fired.
INV_OpenerBounded == done => ticks <= Deadline \/ timedOut

\* A fired opener deadline resets the stream on the wire, so the serving
\* handler sees it.
INV_TimeoutResetsWire == timedOut => peerSawReset

\* Every open stream eventually reaches the opener's deadline timeout and the
\* peer observes the reset.
LIVE_OpenerEnds == done => <>(timedOut /\ peerSawReset)
====
