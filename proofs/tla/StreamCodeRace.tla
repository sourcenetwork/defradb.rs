---- MODULE StreamCodeRace ----
\* The pump checked for a request and found none. The handler then sends
\* its code before the pump checks the write queue or the deadline.
\* A reset must keep the queue alive. Only the winning stop may succeed.
\* crates/database/pinc/src/protocol_stream.rs: ProtocolSendStream::reset, pump_recv.
CONSTANTS CloseEarly, AckCancel  \* Plant either mistake separately.
VARIABLES half, phase, closed, result  \* Which request, when, queue end and reply.
vars == <<half, phase, closed, result>>  \* Track one half at a time.
Init == /\ half \in {"reset", "stop"}  \* Either handler can run next.
        /\ phase = "polled"  \* The pump missed the request on this poll.
        /\ closed = FALSE  \* The write queue is open.
        /\ result = "waiting"  \* No reply has arrived.
Send == /\ phase = "polled"  \* The handler runs between polls.
        /\ phase' = "queued"  \* Its request is now ready.
        /\ closed' = (half = "reset" /\ CloseEarly)  \* A broken reset drops the sender.
        /\ UNCHANGED <<half, result>>  \* Still waiting for confirmation.
Finish == /\ phase = "queued"  \* Resume the pump after the handler sends.
          /\ phase' = "sent"  \* The pump sends the requested code.
          /\ result' = "ok"  \* The pump confirms the request.
          /\ UNCHANGED <<half, closed>>  \* No other actor moved.
Cancel == /\ phase = "queued" /\ half = "stop"  \* The deadline wins this poll.
          /\ phase' = "cancelled"  \* The node's code goes out instead.
          /\ result' = IF AckCancel THEN "ok" ELSE "failed"  \* Never confirm a lost stop.
          /\ UNCHANGED <<half, closed>>  \* This is not a send queue event.
Spec == Init /\ [][Send \/ Finish \/ Cancel]_vars  \* Allow either order.
\* A pump checking the write queue cannot mistake a pending reset for a drop.
QueueAlive == phase = "queued" => ~closed
\* Only the handler's code may earn a successful reply.
ExactReply == result = "ok" => phase = "sent"
====
