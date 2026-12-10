----------------------------- MODULE DeliveryFrames -----------------------------
\* A subscriber opens a stream of updates. The stream first checks the
\* request once, then turns each committed update into a frame: data when the
\* update matches, nothing when it does not, an error when its query fails, a
\* resync notice when an update was lost. The queue may also end, and its end
\* is checked for a loss like every message is: a loss recorded after the last
\* message, just before the queue closed, is still reported. The server may
\* start closing at any time. What must never happen: data before the stream
\* said it is ready; anything but the final complete after an error or a
\* resync notice; any frame after complete; a stream that ends without its
\* complete; a loss read as a plain end; a stream left open once the server is
\* closing, even one waiting on a query or a visibility check that never
\* answers.
\* This models `graphql` in crates/database/db/src/stream/delivery/graphql.rs
\* and `events` in crates/database/db/src/stream/delivery/event_bus.rs, the
\* transport-agnostic streams every socket (HTTP SSE, P2P) carries, with
\* `unless_closing` and `next_unless_closing` in
\* crates/database/db/src/stream/closing.rs.
\* Only the GraphQL stream reads the dropped counter: its subscription is
\* opened with `subscribe_closing_on_overflow`, whose queue closes on a drop,
\* so a loss is always visible to it. The raw event stream uses ordinary
\* `subscribe`, whose queue stays open after a drop and whose stream never
\* reads the counter, so `LossAware = FALSE` models it: it shares the frame
\* order, the open check and the closing behaviour, but claims nothing about
\* losses.
\* A red run removes one guard and shows the failure it lets through.
EXTENDS Naturals, Sequences

\* Which guard a red run removes: "none", "ready", "error", "after",
\* "complete", "close", "pending", "eof".
CONSTANT Bug
\* Whether the modelled stream reads the dropped counter (GraphQL) or not
\* (the raw event stream).
CONSTANT LossAware

\* At most this many updates' frames go out, which keeps the model finite.
MaxFrames == 5

\* phase: "check" before the open check, "live" while updates stream,
\* "pending" while an update's callback has not answered, "ended" once the
\* stream stopped.
\* closing: the server has started closing.
\* lost: the publisher dropped an update the stream has not reported yet.
\* ever: some update was dropped, whether or not the stream reported it.
\* out: every frame the stream sent, in order.
VARIABLES phase, closing, lost, ever, out
\* Every variable, for the clauses that keep them unchanged.
vars == <<phase, closing, lost, ever, out>>

\* The stream has sent nothing, the server is running, nothing was lost.
Init == phase = "check" /\ closing = FALSE /\ lost = FALSE /\ ever = FALSE
        /\ out = <<>>

\* The server starts closing; it never stops closing once started.
Close ==
  \* Only once.
  /\ ~closing
  /\ closing' = TRUE
  \* The stream is not touched.
  /\ UNCHANGED <<phase, lost, ever, out>>

\* The publisher drops an update: its bounded queue was full, so the stream
\* will miss it. Only a stream that is reading updates can notice.
Drop ==
  \* Only for a stream that reads the dropped counter, while it reads updates,
  \* and only one loss at a time.
  /\ LossAware
  /\ phase \in {"live", "pending"} /\ ~lost
  \* The loss is owed to the subscriber until the stream reports it, and it
  \* was taken in, which no later step can undo.
  /\ lost' = TRUE /\ ever' = TRUE
  \* Nothing else changes.
  /\ UNCHANGED <<phase, closing, out>>

\* The stream ends with the frames `last`, ending in complete, owing `owed`
\* losses afterwards (none once it reported them). The red "complete" run
\* forgets the complete.
End(last, owed) ==
  \* The last frames go out, with or without their complete.
  /\ out' = out \o (IF Bug = "complete" THEN SubSeq(last, 1, Len(last) - 1)
                                         ELSE last)
  \* The stream stops, with `owed` left unreported.
  /\ phase' = "ended" /\ lost' = owed
  \* The server's closing and what was taken in do not move.
  /\ UNCHANGED <<closing, ever>>

\* The open check: a closing server completes the stream at once; a good or
\* maybe-good request makes it ready; a bad one sends its error and completes.
\* The red "ready" run goes live without saying it is ready.
OpenCheck ==
  \* Only before the check.
  /\ phase = "check"
  /\ IF closing
     THEN \* Closing won the race: complete and stop.
          End(<<"complete">>, FALSE)
     ELSE \E bad \in BOOLEAN :
            IF bad
            THEN \* The request is invalid: its error, then complete.
                 End(<<"error", "complete">>, FALSE)
            ELSE \* The request stands: ready (unless the red run skips it).
                 /\ out' = IF Bug = "ready" THEN out ELSE Append(out, "ready")
                 /\ phase' = "live"
                 \* The server's closing, the owed losses and what was taken
                 \* in do not move.
                 /\ UNCHANGED <<closing, lost, ever>>

\* An update reaches the live stream, which first checks for a loss and then
\* asks its callback about the update: the scoped query (`graphql`) or the
\* visibility check (`events`). Once closing has begun no update is read
\* (closing is checked first); the red "close" run keeps reading.
Receive ==
  \* Only while live and, unless the red run ignores it, not closing.
  /\ phase = "live" /\ (~closing \/ Bug = "close")
  /\ IF lost
     THEN \* A recorded loss asks the subscriber to resync before anything
          \* else; only the red "eof" run misses it, and only at the queue's
          \* end (`EndOfQueue`), never on a message.
          End(<<"resync", "complete">>, FALSE)
     ELSE \* The callback is pending.
          /\ phase' = "pending"
          \* Nothing goes out yet, and nothing else moves.
          /\ UNCHANGED <<out, closing, lost, ever>>

\* The pending callback answers, perhaps after closing has begun (it may also
\* never answer: nothing makes it). The update matched, did not match, or
\* failed. A loss recorded while the callback ran is still owed afterwards.
\* An answer that is already ready wins the race with closing (`unless_closing`
\* is a `select`), so it may still send its data; `EndOnClose` then ends the
\* stream. `ClosingEnds` covers the case: the answer is not put off forever.
Answer ==
  \* Only while a callback is pending.
  /\ phase = "pending"
  /\ \E result \in {"data", "empty", "error"} :
       CASE result = "data" ->
              \* A matching update is sent as data, and the stream goes on
              \* (then `EndOnClose` ends it if the server is closing).
              /\ out' = Append(out, "data") /\ phase' = "live"
              /\ UNCHANGED <<closing, lost, ever>>
         [] result = "empty" ->
              \* An update the subscription filters away sends nothing, and
              \* the stream goes back to live: it may read another update or
              \* its queue's end, and it does not answer this callback again.
              /\ phase' = "live"
              /\ UNCHANGED <<out, closing, lost, ever>>
         [] result = "error" ->
              \* A failed query sends its error and completes; the red
              \* "error" run sends the error and keeps streaming.
              IF Bug = "error"
              THEN /\ out' = Append(out, "error") /\ phase' = "live"
                   /\ UNCHANGED <<closing, lost, ever>>
              ELSE End(<<"error", "complete">>, FALSE)

\* A live stream sees the server closing and completes, also while its
\* callback is pending (`unless_closing` races the callback against closing).
\* The red "after" run sends complete but keeps streaming; the red "close" run
\* never looks; the red "pending" run waits for a pending callback first.
EndOnClose ==
  \* Only while live or waiting on a callback, once closing has begun, unless
  \* the red run never looks.
  /\ phase \in IF Bug = "pending" THEN {"live"} ELSE {"live", "pending"}
  /\ closing /\ Bug # "close"
  /\ IF Bug = "after"
     THEN \* Complete goes out, but the stream stays live; bound it.
          /\ Len(out) < MaxFrames
          /\ out' = Append(out, "complete") /\ phase' = "live"
          \* Nothing else moves: the server stays closing and the owed
          \* losses stay owed.
          /\ UNCHANGED <<closing, lost, ever>>
     ELSE \* Closing ends the stream; a loss still owed dies with it.
          End(<<"complete">>, FALSE)

\* The queue ends while the stream is live. Its end is checked for a loss
\* like every message is: a loss recorded after the last message, before the
\* queue closed, still asks for a resync. The red "eof" run reads the end as a
\* plain complete.
EndOfQueue ==
  \* Only while live and, unless the red run ignores it, not closing.
  /\ phase = "live" /\ (~closing \/ Bug = "close")
  /\ IF lost /\ Bug # "eof"
     THEN \* A loss is still owed: the resync goes out, then complete.
          End(<<"resync", "complete">>, FALSE)
     ELSE \* No loss to report: the stream is simply complete.
          End(<<"complete">>, FALSE)

\* The server closes, the publisher drops one, or the stream takes its next
\* step; updates stop at the bound, but the check, the queue's end, a pending
\* answer and the end on closing are always possible.
Next == Close \/ Drop \/ OpenCheck \/ (Len(out) < MaxFrames /\ Receive)
          \/ Answer \/ EndOfQueue \/ EndOnClose

\* The whole behaviour: the stream keeps checking for closing and running its
\* check, so neither is put off forever.
Spec == Init /\ [][Next]_vars /\ WF_vars(OpenCheck) /\ WF_vars(EndOnClose)

\* The positions of `frame` in what the stream sent.
At(frame) == {i \in 1..Len(out) : out[i] = frame}

\* No data goes out before the stream said it is ready.
INV_ReadyBeforeData ==
  \A i \in At("data") : \E j \in At("ready") : j < i
\* After an error or a resync notice, only the final complete may follow.
INV_TerminalLast ==
  \A i \in At("error") \cup At("resync") :
    \A j \in (i + 1)..Len(out) : out[j] = "complete"
\* Nothing follows complete.
INV_NothingAfterComplete == \A i \in At("complete") : i = Len(out)
\* A stream that stopped sent complete as its last frame.
INV_EndsWithComplete ==
  phase = "ended" => Len(out) > 0 /\ out[Len(out)] = "complete"
\* A stream that took in a loss never reads it as a plain end: unless closing
\* or a failed query ended it first, it sent the resync before its complete.
INV_LossReported ==
  LossAware /\ phase = "ended" /\ ~closing /\ ever =>
    At("resync") # {}
    \/ (Len(out) >= 2 /\ out[Len(out) - 1] = "error")
\* Once the server is closing, the stream eventually stops.
ClosingEnds == closing ~> phase = "ended"
=============================================================================
