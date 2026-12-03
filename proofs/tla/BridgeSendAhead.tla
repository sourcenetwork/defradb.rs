---- MODULE BridgeSendAhead ----
\* The story. A stream handler writes its reply through a send half that
\* cannot touch the network itself: each write and the finish go as ops
\* down a channel to a pump on the endpoint's thread, and the pump hands
\* back one answer per op, in order. To save a wait on that thread per
\* write, a handler's write returns as soon as its op is queued, while at
\* most Limit bytes of its writes are still unanswered; the finish then
\* waits for every answer. An opener's half has Limit 0: each write waits
\* for its own answer.
\*
\* What can happen: the handler writes, finishes or reads answers; the
\* pump takes ops one at a time and any of them may fail (the peer left),
\* after which the pump is gone and a later op cannot be sent.
\*
\* What must never happen: a finish reads as delivered although some op
\* failed; a send that finds the pump gone hides the failure that ended it;
\* the queues hold more than Queue ops; a write returns while more than
\* Limit bytes are unanswered.
\*
\* Code this models:
\*   crates/database/pinc/src/protocol_stream.rs ProtocolSendStream::run
\*     (HWrite, HFinish: the count wait, the send, the byte wait),
\*     ProtocolSendStream::finish_ops and ProtocolSendStream::flush
\*     (HFinish then HAnswer until nothing is unanswered),
\*     ProtocolSendStream::answer (HAnswer, HClosed), pump_send (Pump),
\*     bridge (the two channels, SEND_QUEUE each, and the half's limit:
\*     HANDLER_SEND_AHEAD for a handler, 0 for an opener).
EXTENDS Naturals, Sequences

CONSTANTS
  Sizes,        \* the sizes a write may have, in bytes
  Writes,       \* the most writes the handler makes
  Queue,        \* SEND_QUEUE: the most ops the half leaves unanswered
  Limit,        \* the most unanswered bytes a write may return with
  QueueMode,    \* "Bounded": a send waits for room; "Unbounded": the bug that never waits
  AheadMode,    \* "Bounded": a write waits until within Limit; "Unbounded": the bug that returns at once
  FinishMode,   \* "Flush": a finish waits for every answer; "NoFlush": the bug that returns at once
  SendFailMode  \* "Flush": a failed send reads the answers first; "Closed": the bug that reports only "closed"

VARIABLES
  hs,           \* what the handler is doing: "idle", "draining", "flushing", "failing" or "done"
  written,      \* how many writes the handler made
  unanswered,   \* the sizes of the ops whose answer the handler has not read, oldest first (a finish is 0)
  ops,          \* the ops in the channel to the pump, oldest first
  answers,      \* the pump's answers not read yet, oldest first
  pump,         \* "alive", or "gone" once it failed an op or finished
  failed,       \* whether the pump failed some op
  result        \* what the handler was told: "none", "ok", "err" (the failure) or "closed"

\* All the variables, for stuttering steps.
vars == <<hs, written, unanswered, ops, answers, pump, failed, result>>

\* The sum of a sequence of numbers.
RECURSIVE SumSeq(_)
\* Empty sums to zero; otherwise the head plus the sum of the rest.
SumSeq(s) == IF s = <<>> THEN 0 ELSE Head(s) + SumSeq(Tail(s))

\* The bytes of writes the handler has sent and not heard back about.
Ahead == SumSeq(unanswered)

\* Nothing has happened yet.
Init == /\ hs = "idle"
        \* no write made
        /\ written = 0
        \* nothing waits for an answer
        /\ unanswered = <<>>
        \* the pump's channel is empty
        /\ ops = <<>>
        \* no answer is waiting
        /\ answers = <<>>
        \* the pump runs
        /\ pump = "alive"
        \* nothing failed
        /\ failed = FALSE
        \* the handler was told nothing
        /\ result = "none"

\* The send half has room for one more op: the count wait is done, or the
\* bug skips it.
Room == QueueMode = "Unbounded" \/ Len(unanswered) < Queue

\* The handler sends `op`, which carries `size` bytes, and, when the send
\* works, moves to `after` having been told `told`. The pump being gone,
\* the send fails: the guard reads the answers first, so the failure that
\* ended the pump is what the handler hears; the bug reports "closed" at
\* once.
Send(op, size, after, told) ==
  IF pump = "alive"
  THEN \* the op joins the pump's channel
       /\ ops' = Append(ops, op)
       \* and waits for its answer
       /\ unanswered' = Append(unanswered, size)
       \* the handler goes on as the op says
       /\ hs' = after
       \* and is told what the op says
       /\ result' = told
       \* the pump's side stays as it is
       /\ UNCHANGED <<answers, pump, failed>>
  ELSE \* the pump is gone: the op goes nowhere
       /\ UNCHANGED <<ops, unanswered, answers, pump, failed>>
       \* the guard reads the answers left (or ends at once if none are left)
       /\ hs' = IF SendFailMode = "Flush" /\ unanswered # <<>> THEN "failing" ELSE "done"
       \* the bug, and a send with nothing left to read, say "closed"
       /\ result' = IF SendFailMode = "Flush" /\ unanswered # <<>> THEN result ELSE "closed"

\* The handler writes `size` bytes. It returns at once while the bytes
\* unanswered stay within Limit; otherwise it waits for answers first.
HWrite(size) == /\ hs = "idle"
                \* it has writes left to make
                /\ written < Writes
                \* the queue has room for the op
                /\ Room
                \* one more write made
                /\ written' = written + 1
                \* the byte wait: over Limit it drains answers (the bug never does)
                /\ Send([kind |-> "W", size |-> size], size,
                        IF AheadMode = "Bounded" /\ Ahead + size > Limit
                        THEN "draining" ELSE "idle",
                        result)

\* The handler finishes. The guard waits for every answer; the bug returns
\* "ok" at once.
HFinish == /\ hs = "idle"
           \* the queue has room for the op
           /\ Room
           \* writes made stay as they are
           /\ UNCHANGED written
           \* send the finish, then flush; the bug is done, read as delivered
           /\ IF FinishMode = "Flush"
              THEN Send([kind |-> "F", size |-> 0], 0, "flushing", result)
              ELSE Send([kind |-> "F", size |-> 0], 0, "done", "ok")

\* The handler reads the oldest answer: while draining or flushing, or
\* when the queue is full and it needs room. A failure ends the handler
\* with it.
HAnswer == /\ answers # <<>>
           \* it is waiting for an answer
           /\ \/ hs \in {"draining", "flushing", "failing"}
              \/ hs = "idle" /\ Len(unanswered) >= Queue /\ QueueMode = "Bounded"
           \* the answer leaves the channel
           /\ answers' = Tail(answers)
           \* and its op is no longer unanswered
           /\ unanswered' = Tail(unanswered)
           \* a failure is what the handler hears; otherwise it goes on
           /\ IF Head(answers) = "err"
              THEN /\ hs' = "done"
                   \* the failure itself
                   /\ result' = "err"
              ELSE /\ hs' = CASE hs = "draining" ->
                                   \* within Limit again: the write returns
                                   IF SumSeq(Tail(unanswered)) > Limit THEN "draining" ELSE "idle"
                              [] hs \in {"flushing", "failing"} ->
                                   \* every answer read: the finish or the failed send returns
                                   IF Tail(unanswered) = <<>> THEN "done" ELSE hs
                              [] OTHER -> hs
                   \* a flush that read everything holds; a failed send with no failure read says "closed"
                   /\ result' = IF Tail(unanswered) = <<>> /\ hs = "flushing" THEN "ok"
                                ELSE IF Tail(unanswered) = <<>> /\ hs = "failing" THEN "closed"
                                ELSE result
           \* writes made, the pump's channel and the pump stay as they are
           /\ UNCHANGED <<written, ops, pump, failed>>

\* The handler waits for an answer that never comes: the pump is gone and
\* its channel empty, so it hears "closed".
HClosed == /\ answers = <<>>
           \* the pump is gone
           /\ pump = "gone"
           \* the handler waits on an answer
           /\ hs \in {"draining", "flushing", "failing"}
           \* it stops
           /\ hs' = "done"
           \* with "closed"
           /\ result' = "closed"
           \* nothing else moves
           /\ UNCHANGED <<written, unanswered, ops, answers, pump, failed>>

\* The pump takes the oldest op and answers it, ok or failed. A failure or
\* a finish ends the pump.
Pump == /\ pump = "alive"
        \* an op is waiting
        /\ ops # <<>>
        \* it leaves the channel
        /\ ops' = Tail(ops)
        \* the network lands it or the peer left
        /\ \E outcome \in {"ok", "err"}:
             \* its answer, in order
             /\ answers' = Append(answers, outcome)
             \* the pump ends on a failure or once it finished
             /\ pump' = IF outcome = "err" \/ Head(ops).kind = "F" THEN "gone" ELSE "alive"
             \* a failure is remembered
             /\ failed' = (failed \/ outcome = "err")
        \* the handler's side stays as it is
        /\ UNCHANGED <<hs, written, unanswered, result>>

\* A finished handler does nothing more.
Done == hs = "done" /\ UNCHANGED vars

\* Every step the system can take.
Next == \/ \E size \in Sizes : HWrite(size)
        \/ HFinish
        \/ HAnswer
        \/ HClosed
        \/ Pump
        \/ Done

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK == /\ hs \in {"idle", "draining", "flushing", "failing", "done"}
              \* writes made
              /\ written \in 0..Writes
              \* sizes, a finish being 0
              /\ unanswered \in Seq(Sizes \cup {0})
              \* ops of the two kinds
              /\ ops \in Seq([kind : {"W", "F"}, size : Sizes \cup {0}])
              \* answers
              /\ answers \in Seq({"ok", "err"})
              \* the pump's state
              /\ pump \in {"alive", "gone"}
              \* failed or not
              /\ failed \in BOOLEAN
              \* what the handler heard
              /\ result \in {"none", "ok", "err", "closed"}

\* A finish that reads as delivered had nothing fail: no failed write is
\* hidden behind the writes that returned before they landed.
INV_FinishTruthful == result = "ok" => ~failed

\* A handler told "closed" did not miss the failure that ended the pump.
INV_ReasonKept == result = "closed" => ~failed

\* Neither channel holds more than Queue ops, so the pump never waits to
\* hand back an answer.
INV_CountBounded == Len(ops) <= Queue /\ Len(answers) <= Queue

\* A write returns only within Limit unanswered bytes.
INV_BytesBounded == hs = "idle" => Ahead <= Limit
====
