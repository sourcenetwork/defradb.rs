---- MODULE EmbedderStream ----
\* The story. An application embedding a node registers its own stream
\* protocols. Peers open streams on the node's connections, each starting
\* with a tag. The node reads the request under the inbound budget, then
\* lends the stream to the application's handler on a task of the edge pool,
\* away from the endpoint thread. Bounded queues carry items both ways, so a
\* slow handler backpressures its own stream rather than making memory grow.
\* The request's room in the budget goes with the request: the handler gives
\* it back by releasing the request, or by stopping.
\*
\* When the protocol's deadline passes or the connection closes, the endpoint
\* fires the stream's cancel: the pumps on the endpoint thread reset the
\* stream at once, without waiting for the handler. Then the endpoint aborts
\* the handler task. That is a second, separate step: the handler stops only
\* at its next await, so one busy in synchronous code runs on until it
\* yields, and it keeps its room until it really stops. The edge task gets no
\* deadline of its own, so only the protocol's deadline cuts a handler. When
\* the node shuts down, the endpoint drops its serving tasks, and dropping one
\* aborts its handler task rather than leaving it running alone. When the
\* edge pool has stopped taking work, a handler task cannot start: the
\* request was read, no handler runs, and the stream is reset at once.
\* A handler may finish, may release its request and hang, may keep its
\* request and hang, or may spend a while in synchronous code.
\*
\* What can happen: a peer opens streams, some with a tag nobody registered;
\* handlers finish, release their request, hang, block in synchronous code,
\* or run out of time; the edge pool stops taking work; the node revokes a
\* peer; the node shuts down.
\*
\* What must never happen: a stream with an unregistered tag reaches a
\* handler; a peer holds more than its share of the budget; room is held for
\* a request nobody keeps any more (so a hung handler that let its request go
\* still locks its peer out); a revoked peer keeps an open connection; a
\* stream is still served after shutdown; a stream stays open past its
\* deadline, because a write in flight or a handler busy in synchronous code
\* holds it; an opener's finish reads as delivered after the node cancelled
\* the stream, its data never taken; a bridge queue grows without a bound; a
\* stream is served with no handler task behind it; a handler is cut by
\* anything but its own deadline, a closed connection, shutdown or a closed edge scope; a handler
\* never receives its cancel; or a handler runs forever.
\*
\* Code this models:
\*   crates/database/pinc/src/serve.rs Node::serve_stream (Arrive, the tag
\*     check), Node::admit (Busy), serve_protocol (Handoff: the lease moves
\*     into the ProtocolRequest and the handler task is spawned on the edge
\*     pool, wrapped in HandlerTask, its edge deadline off with
\*     .within(Duration::MAX); Return; Deadline and Cut fire the stream's
\*     cancel, then abort the handler task), HandlerTask (Shutdown: dropping
\*     the serving future aborts the handler task);
\*   crates/foundation/edge/src/handle.rs Edge::spawn (SpawnRefused: an edge
\*     that stopped taking work drops the future, so the bridged halves go);
\*   crates/foundation/edge/src/task.rs Task::within (EdgeExpires: the edge's
\*     own deadline, off for a handler task, so a handler task can be cut by
\*     the edge only once the edge has stopped);
\*   crates/database/pinc/src/stream_protocols.rs StreamProtocols::get (the tag
\*     check), ProtocolRequest::release (DropRequest: releasing it frees the room),
\*     StreamHandler::handle (the handler; Spin and Yield are its synchronous work);
\*   crates/database/pinc/src/protocol_stream.rs bridge (bounds both queues,
\*     HandlerQueues and PumpDrains: a handler's writes queue ahead of their
\*     answers up to four ops and 256 KiB, and a receive pump gathers what
\*     its stream holds into chunks of at most 64 KiB, four of them; it also
\*     returns the StreamCancel),
\*     StreamCancel::fire (Fire: the pumps reset the send side and stop the
\*     receive side, code 7, at once), pump_send (BlockWrite: a write waits on
\*     the opener's window; the cancel races a write in flight),
\*     finish_outcome (OpenerFinish: only STOP_HANDLED, code 8, lets a
\*     finish hold);
\*   crates/database/pinc/src/endpoint.rs Node::deny (Revoke: every session of
\*     the peer ends within the call);
\*   crates/database/pinc/src/command.rs Command::Shutdown (Shutdown: the
\*     endpoint closes, and every connection with it).
EXTENDS Naturals, FiniteSets

CONSTANTS
  Streams,        \* every stream any peer opens in this run
  Peers,          \* every peer that opens a stream
  PeerOf,         \* the peer that opened each stream
  Registered,     \* the streams whose tag some protocol registered
  Stuck,          \* the streams whose handler never returns
  Blocking,       \* the streams whose handler may spend a while in synchronous code
  Share,          \* how many requests one peer may hold room for at once
  TagMode,        \* "Check": unknown tags are reset; "Any": nothing is checked
  LeaseMode,      \* "WithRequest": room goes back when the handler releases its request; "UntilReturn": it is held until the handler returns
  DeadlineMode,   \* "Deadline": every handler has one; "None": a handler may run forever
  RevokeMode,     \* "Close": a revocation closes the peer's connection; "BarOnly": it only stops new ones
  ShutdownMode,   \* "Abort": shutdown aborts every serving task; "None": they keep running
  Unread,         \* the streams whose opener stops reading, so a long write blocks
  DropMode,       \* "Signal": the cancel resets the stream mid-write; "None": the write in flight runs on
  FinishMode,     \* "Handled": a returned handler stops with code 8, the one stop a finish holds on; "AnyCancel": it stops with 7, the cancel's code, and a finish holds on 7
  BridgeMode,     \* "Bounded": the bridge queues at most BridgeCapacity items; "Unbounded": one more is accepted
  BridgeCapacity, \* how many items each bounded bridge direction may queue
  CancelMode,     \* "Delivered": the endpoint's abort reaches the handler task; "Never": the task keeps running
  ResetMode,      \* "Endpoint": the pumps reset the stream when the cancel fires; "AfterYield": only once the handler task lets go of its halves
  SpawnMode,      \* "Drop": a refused spawn drops the request and its halves; "Hold": the stream stays open with no handler
  EdgeDeadlineMode, \* "Max": no edge deadline, cut only when the edge stops; "Default": the edge deadline may cut it; "AfterCancel": the old Max guard
  HandlerDropMode \* "Abort": dropping the serving task aborts its handler; "Detach": the handler task runs on alone

VARIABLES
  phase,          \* where each stream is: idle, reading, serving, lingering, ended or reset
  leased,         \* whether each stream holds room in the budget
  kept,           \* whether each stream's handler still keeps its request
  writing,        \* whether each stream's send half is blocked in a write the opener does not read
  spinning,       \* whether each stream's handler is in synchronous code, not at an await
  open,           \* whether each peer's connection is open
  revoked,        \* whether each peer was revoked
  down,           \* whether the node has shut down
  edgeOpen,       \* whether the edge pool still takes new tasks
  stop,           \* why the node stopped each stream's upload: none yet, handled, cancelled or refused
  fin,            \* each opener's finish: none yet, sent before any stop, ok or failed
  handler,        \* each stream's handler task: none, running, returned, stopped from outside, or cut when the edge's scope closes
  cancel,         \* the endpoint's abort of the handler task: none yet, sent, or seen by the handler
  queued          \* items waiting in one bridge direction for each stream

\* All the variables, for stuttering steps.
vars == <<phase, leased, kept, writing, spinning, open, revoked, down, edgeOpen,
          stop, fin, handler, cancel, queued>>

\* The phases a stream can be in. "lingering": its cancel fired, but the
\* stream is still open, held by a write in flight or a busy handler.
Phases == {"idle", "reading", "serving", "lingering", "ended", "reset"}

\* The streams of peer p holding budget room right now.
Held(p) == {s \in Streams : leased[s] /\ PeerOf[s] = p}

\* Whether peer p may take room for one more request.
Room(p) == Cardinality(Held(p)) < Share

\* A write in flight that the cancel does not race keeps stream s open.
WriteHolds(s) == writing[s] /\ DropMode = "None"

\* The stream stays open when the cancel fires: a write the cancel does not
\* race holds it, or the reset waits for a handler busy in synchronous code.
Lingers(s) == WriteHolds(s) \/ (ResetMode = "AfterYield" /\ spinning[s])

\* What stream s becomes once its handler task let go of its halves: reset,
\* unless a write the cancel does not race still holds it open.
Gone(s) == IF phase[s] \in {"serving", "lingering"}
             THEN IF WriteHolds(s) THEN "lingering" ELSE "reset"
             ELSE phase[s]

\* Nothing has happened yet: every connection open, no room taken.
Init == /\ phase = [s \in Streams |-> "idle"]
        \* no stream holds room
        /\ leased = [s \in Streams |-> FALSE]
        \* no handler holds a request
        /\ kept = [s \in Streams |-> FALSE]
        \* no write is in flight
        /\ writing = [s \in Streams |-> FALSE]
        \* no handler is in synchronous code
        /\ spinning = [s \in Streams |-> FALSE]
        \* every peer is connected
        /\ open = [p \in Peers |-> TRUE]
        \* no peer is revoked
        /\ revoked = [p \in Peers |-> FALSE]
        \* the node is running
        /\ down = FALSE
        \* the edge pool takes work
        /\ edgeOpen = TRUE
        \* no stream is stopped
        /\ stop = [s \in Streams |-> "none"]
        \* no opener has finished
        /\ fin = [s \in Streams |-> "none"]
        \* no handler task has started
        /\ handler = [s \in Streams |-> "none"]
        \* no abort has been sent
        /\ cancel = [s \in Streams |-> "none"]
        \* no bridge item is queued
        /\ queued = [s \in Streams |-> 0]

\* A stream with a tag nobody registered is reset before anything is read.
Unknown(s) == /\ phase[s] = "idle"
              \* only when the node checks tags
              /\ TagMode = "Check"
              \* the stream's tag is not a registered one
              /\ s \notin Registered
              \* it is reset with the unknown-service code
              /\ phase' = [phase EXCEPT ![s] = "reset"]
              \* the opener's upload is refused
              /\ stop' = [stop EXCEPT ![s] = "refused"]
              \* nothing else moves
              /\ UNCHANGED <<leased, kept, writing, spinning, open, revoked, down, edgeOpen, fin, handler, cancel, queued>>

\* A stream whose tag is known (or not checked) takes room and starts
\* reading its request, on a live connection of a running node.
Arrive(s) == /\ phase[s] = "idle"
             \* the tag passed the check, or there is no check
             /\ (TagMode = "Any" \/ s \in Registered)
             \* the node is running
             /\ ~down
             \* the connection carrying it is open
             /\ open[PeerOf[s]]
             \* its peer has room left in its share
             /\ Room(PeerOf[s])
             \* the stream reads its request
             /\ phase' = [phase EXCEPT ![s] = "reading"]
             \* holding room for it
             /\ leased' = [leased EXCEPT ![s] = TRUE]
             \* nothing else moves
             /\ UNCHANGED <<kept, writing, spinning, open, revoked, down, edgeOpen, stop, fin, handler, cancel, queued>>

\* No room frees up before the admit deadline: the stream is reset busy.
Busy(s) == /\ phase[s] = "idle"
           \* its peer's share is full
           /\ ~Room(PeerOf[s])
           \* it is reset with the busy code
           /\ phase' = [phase EXCEPT ![s] = "reset"]
           \* the opener's upload is refused
           /\ stop' = [stop EXCEPT ![s] = "refused"]
           \* nothing else moves
           /\ UNCHANGED <<leased, kept, writing, spinning, open, revoked, down, edgeOpen, fin, handler, cancel, queued>>

\* The request is read and the edge pool takes the handler task, which
\* holds the request and, with it, the request's room.
Handoff(s) == /\ phase[s] = "reading"
              \* the connection is still open
              /\ open[PeerOf[s]]
              \* the edge pool still takes work
              /\ edgeOpen
              \* the handler is serving
              /\ phase' = [phase EXCEPT ![s] = "serving"]
              \* it holds the request
              /\ kept' = [kept EXCEPT ![s] = TRUE]
              \* its handler task runs on the edge pool
              /\ handler' = [handler EXCEPT ![s] = "running"]
              \* nothing else moves; the room stays with the request
              /\ UNCHANGED <<leased, writing, spinning, open, revoked, down, edgeOpen, stop, fin, cancel, queued>>

\* The request is read, but the edge pool has stopped taking work: the spawn
\* is refused and no handler runs. The guard: the refused spawn drops the
\* task's future, and the request and bridged halves with it, so the pumps
\* reset the stream (code 7) and the room goes back. The bug keeps them: the
\* stream stays open, holding its request, with no handler behind it.
SpawnRefused(s) == /\ phase[s] = "reading"
                   \* the connection is still open, so the request was read
                   /\ open[PeerOf[s]]
                   \* the edge pool refuses the handler task
                   /\ ~edgeOpen
                   \* the guard: dropped and reset, unless the bug holds the stream open
                   /\ IF SpawnMode = "Drop"
                        THEN /\ phase' = [phase EXCEPT ![s] = "reset"]
                             \* the request went with the future, and its room
                             /\ leased' = [leased EXCEPT ![s] = FALSE]
                             \* the pumps reset the stream: cancelled
                             /\ stop' = [stop EXCEPT ![s] = "cancelled"]
                             \* no request is kept
                             /\ UNCHANGED kept
                        ELSE /\ phase' = [phase EXCEPT ![s] = "serving"]
                             \* the request is kept, with its room
                             /\ kept' = [kept EXCEPT ![s] = TRUE]
                             \* the room stays and nothing stops the upload
                             /\ UNCHANGED <<leased, stop>>
                   \* no handler task exists, and nothing else moves
                   /\ UNCHANGED <<writing, spinning, open, revoked, down, edgeOpen, fin, handler, cancel, queued>>

\* The edge pool stops taking new tasks, as when the node begins to stop;
\* the endpoint may still be serving.
EdgeCloses == /\ edgeOpen
              \* it takes no more work
              /\ edgeOpen' = FALSE
              \* nothing else moves
              /\ UNCHANGED <<phase, leased, kept, writing, spinning, open, revoked, down, stop, fin, handler, cancel, queued>>

\* The bridge admits one more item. A bounded bridge allows at most
\* BridgeCapacity; the unbounded bug allows one more so TLC can expose it.
HandlerQueues(s) == /\ phase[s] = "serving"
                    \* the handler task is running
                    /\ handler[s] = "running"
                    \* the queue still has room in this mode
                    /\ queued[s] < IF BridgeMode = "Bounded" THEN BridgeCapacity ELSE BridgeCapacity + 1
                    \* the item waits for the handler or the peer
                    /\ queued' = [queued EXCEPT ![s] = queued[s] + 1]
                    \* nothing else moves
                    /\ UNCHANGED <<phase, leased, kept, writing, spinning, open, revoked, down, edgeOpen, stop, fin, handler, cancel>>

\* The pump or handler takes one queued item, freeing its bridge slot.
PumpDrains(s) == /\ queued[s] > 0
                 \* one item leaves the queue
                 /\ queued' = [queued EXCEPT ![s] = queued[s] - 1]
                 \* nothing else moves
                 /\ UNCHANGED <<phase, leased, kept, writing, spinning, open, revoked, down, edgeOpen, stop, fin, handler, cancel>>

\* The handler releases its request, perhaps before hanging. Any running
\* handler may, even after its stream was reset.
DropRequest(s) == /\ handler[s] = "running"
                  \* it still holds the request
                  /\ kept[s]
                  \* now it does not
                  /\ kept' = [kept EXCEPT ![s] = FALSE]
                  \* the guard: the room goes with the request, unless the bug holds it until return
                  /\ leased' = [leased EXCEPT ![s] = (LeaseMode = "UntilReturn" /\ leased[s])]
                  \* nothing else moves
                  /\ UNCHANGED <<phase, writing, spinning, open, revoked, down, edgeOpen, stop, fin, handler, cancel, queued>>

\* The handler writes more than the opener's window to an opener that has
\* stopped reading: the write waits for room that never comes.
BlockWrite(s) == /\ phase[s] = "serving"
                 \* its handler task is running
                 /\ handler[s] = "running"
                 \* only an opener that stops reading
                 /\ s \in Unread
                 \* the write is not blocked yet
                 /\ ~writing[s]
                 \* now it is
                 /\ writing' = [writing EXCEPT ![s] = TRUE]
                 \* nothing else moves
                 /\ UNCHANGED <<phase, leased, kept, spinning, open, revoked, down, edgeOpen, stop, fin, handler, cancel, queued>>

\* The handler enters synchronous code and holds its edge thread without
\* reaching an await. It does so only before any abort was sent: once it
\* yields after one, it is never polled again.
Spin(s) == /\ s \in Blocking
           \* its handler task is running a stream it serves
           /\ handler[s] = "running"
           /\ phase[s] = "serving"
           \* not already in synchronous code
           /\ ~spinning[s]
           \* no abort is waiting for it yet
           /\ cancel[s] = "none"
           \* now it is busy
           /\ spinning' = [spinning EXCEPT ![s] = TRUE]
           \* nothing else moves
           /\ UNCHANGED <<phase, leased, kept, writing, open, revoked, down, edgeOpen, stop, fin, handler, cancel, queued>>

\* The handler's synchronous work ends and it reaches an await.
Yield(s) == /\ spinning[s]
            \* it is at an await again
            /\ spinning' = [spinning EXCEPT ![s] = FALSE]
            \* nothing else moves
            /\ UNCHANGED <<phase, leased, kept, writing, open, revoked, down, edgeOpen, stop, fin, handler, cancel, queued>>

\* The connection closed while the request was being read: reset, room freed.
ReadFails(s) == /\ phase[s] = "reading"
                \* the connection is gone
                /\ ~open[PeerOf[s]]
                \* the stream is reset
                /\ phase' = [phase EXCEPT ![s] = "reset"]
                \* holding no room
                /\ leased' = [leased EXCEPT ![s] = FALSE]
                \* the upload is cancelled
                /\ stop' = [stop EXCEPT ![s] = "cancelled"]
                \* nothing else moves
                /\ UNCHANGED <<kept, writing, spinning, open, revoked, down, edgeOpen, fin, handler, cancel, queued>>

\* A handler that does not hang returns, and anything it held goes back.
Return(s) == /\ handler[s] = "running"
             \* only a handler that is not stuck
             /\ s \notin Stuck
             \* nor blocked in a write
             /\ ~writing[s]
             \* nor in the middle of synchronous code
             /\ ~spinning[s]
             \* the endpoint has not begun cancelling it
             /\ cancel[s] = "none"
             \* the task returned
             /\ handler' = [handler EXCEPT ![s] = "returned"]
             \* the stream ends normally, unless the node already ended it
             /\ phase' = [phase EXCEPT ![s] = IF phase[s] = "serving" THEN "ended" ELSE phase[s]]
             \* its room is back
             /\ leased' = [leased EXCEPT ![s] = FALSE]
             \* and its request
             /\ kept' = [kept EXCEPT ![s] = FALSE]
             \* the upload stops as handled, code 8, unless it was stopped already
             /\ stop' = [stop EXCEPT ![s] = IF stop[s] = "none" THEN "handled" ELSE stop[s]]
             \* nothing else moves
             /\ UNCHANGED <<writing, spinning, open, revoked, down, edgeOpen, fin, cancel, queued>>

\* StreamCancel::fire, then the abort: the pumps on the endpoint thread
\* reset the stream at once, with code 7, and an abort is sent to the
\* handler task. The handler keeps its request and room until it stops.
\* The stream stays open only if a write the cancel does not race holds it,
\* or in the old order, where the reset waited for a busy handler to yield.
Fire(s) == /\ phase' = [phase EXCEPT ![s] = IF Lingers(s) THEN "lingering" ELSE "reset"]
           \* a reset stream abandons any write in flight
           /\ writing' = [writing EXCEPT ![s] = IF Lingers(s) THEN writing[s] ELSE FALSE]
           \* the upload is cancelled
           /\ stop' = [stop EXCEPT ![s] = IF stop[s] = "none" THEN "cancelled" ELSE stop[s]]
           \* the abort is on its way to the handler task
           /\ cancel' = [cancel EXCEPT ![s] = "sent"]

\* The protocol's deadline passes while the handler runs: the endpoint fires.
Deadline(s) == /\ phase[s] = "serving"
               \* only when handlers have deadlines
               /\ DeadlineMode = "Deadline"
               \* the endpoint still waits on the handler task
               /\ handler[s] = "running"
               \* one cancel per stream
               /\ cancel[s] = "none"
               \* the cancel fires
               /\ Fire(s)
               \* nothing else moves; the handler keeps its room
               /\ UNCHANGED <<leased, kept, spinning, open, revoked, down, edgeOpen, fin, handler, queued>>

\* The connection closed while the handler runs: the endpoint fires.
Cut(s) == /\ phase[s] = "serving"
          \* its connection is closed
          /\ ~open[PeerOf[s]]
          \* the endpoint still waits on the handler task
          /\ handler[s] = "running"
          \* one cancel per stream
          /\ cancel[s] = "none"
          \* the cancel fires
          /\ Fire(s)
          \* nothing else moves; the handler keeps its room
          /\ UNCHANGED <<leased, kept, spinning, open, revoked, down, edgeOpen, fin, handler, queued>>

\* The abort reaches the handler task at its next await: the task stops, and
\* its request, room and stream halves go with it. A separate step from the
\* fire: a handler busy in synchronous code is not stopped until it yields.
\* The bug never delivers it.
HandlerStops(s) == /\ handler[s] = "running"
                   \* an abort was sent
                   /\ cancel[s] = "sent"
                   \* the guard: the abort reaches the task, unless the bug loses it
                   /\ CancelMode = "Delivered"
                   \* the handler is at an await
                   /\ ~spinning[s]
                   \* it stops
                   /\ handler' = [handler EXCEPT ![s] = "stopped"]
                   \* having seen the abort
                   /\ cancel' = [cancel EXCEPT ![s] = "seen"]
                   \* its room is back
                   /\ leased' = [leased EXCEPT ![s] = FALSE]
                   \* and its request
                   /\ kept' = [kept EXCEPT ![s] = FALSE]
                   \* its halves are gone: a stream still open is reset now
                   /\ phase' = [phase EXCEPT ![s] = Gone(s)]
                   \* a write the cancel races ends with it
                   /\ writing' = [writing EXCEPT ![s] = WriteHolds(s)]
                   \* nothing else moves
                   /\ UNCHANGED <<spinning, open, revoked, down, edgeOpen, stop, fin, queued>>

\* The edge stops and cuts a handler task between polls. The guard: with no
\* edge deadline the edge can cut a handler only after it has stopped. The
\* bug keeps the edge's default deadline, which can cut a handler whose
\* protocol allows it longer.
EdgeExpires(s) == /\ handler[s] = "running"
                  \* the handler is at an await
                  /\ ~spinning[s]
                  \* the guard: with no edge deadline, only after the edge stopped;
                  \* the red mode keeps the old guard and admits a cut after a
                  \* protocol cancel while the edge still runs.
                  /\ CASE EdgeDeadlineMode = "Max" -> ~edgeOpen
                     [] EdgeDeadlineMode = "Default" -> TRUE
                     [] OTHER -> cancel[s] # "none"
                  \* the task is cut
                  /\ handler' = [handler EXCEPT ![s] = "edge"]
                  \* its room is back
                  /\ leased' = [leased EXCEPT ![s] = FALSE]
                  \* and its request
                  /\ kept' = [kept EXCEPT ![s] = FALSE]
                  \* its halves are gone: a stream still open is reset now
                  /\ phase' = [phase EXCEPT ![s] = Gone(s)]
                  \* a write the cancel races ends with it
                  /\ writing' = [writing EXCEPT ![s] = WriteHolds(s)]
                  \* the pumps reset the upload: cancelled
                  /\ stop' = [stop EXCEPT ![s] = IF stop[s] = "none" THEN "cancelled" ELSE stop[s]]
                  \* nothing else moves; no abort was sent
                  /\ UNCHANGED <<spinning, open, revoked, down, edgeOpen, fin, cancel, queued>>

\* The node revokes peer p: it is barred, and its connection closed.
Revoke(p) == /\ ~revoked[p]
             \* the bar is recorded
             /\ revoked' = [revoked EXCEPT ![p] = TRUE]
             \* the guard: the connection closes, unless the bug only bars new ones
             /\ open' = [open EXCEPT ![p] = (RevokeMode = "BarOnly" /\ open[p])]
             \* nothing else moves
             /\ UNCHANGED <<phase, leased, kept, writing, spinning, down, edgeOpen, stop, fin, handler, cancel, queued>>

\* Whether shutdown aborts the serving task of stream s: it is being read or
\* served, or it lingers, and the guard is on.
Aborted(s) == ShutdownMode = "Abort" /\ phase[s] \in {"reading", "serving", "lingering"}

\* Whether dropping the serving task of s sends an abort to its handler: the
\* HandlerTask guard, unless the bug detaches the handler task.
AbortsHandler(s) == Aborted(s) /\ handler[s] = "running" /\ cancel[s] = "none" /\ HandlerDropMode = "Abort"

\* The node shuts down: every serving task is dropped, the edge pool takes no
\* more work, and the endpoint closes with every connection.
Shutdown == /\ ~down
            \* the node is down
            /\ down' = TRUE
            \* every connection closes with the endpoint
            /\ open' = [p \in Peers |-> FALSE]
            \* the edge pool takes no more work
            /\ edgeOpen' = FALSE
            \* the guard: streams still read or served are reset, unless the bug leaves them
            /\ phase' = [s \in Streams |-> IF Aborted(s) THEN "reset" ELSE phase[s]]
            \* a stream with no running handler frees its room; a handler keeps it until it stops
            /\ leased' = [s \in Streams |-> IF Aborted(s) /\ handler[s] # "running" THEN FALSE ELSE leased[s]]
            \* and likewise its request
            /\ kept' = [s \in Streams |-> IF Aborted(s) /\ handler[s] # "running" THEN FALSE ELSE kept[s]]
            \* a reset stream abandons any write in flight
            /\ writing' = [s \in Streams |-> IF Aborted(s) THEN FALSE ELSE writing[s]]
            \* and stops its upload as cancelled
            /\ stop' = [s \in Streams |-> IF Aborted(s) /\ stop[s] = "none" THEN "cancelled" ELSE stop[s]]
            \* dropping a serving task sends its handler task an abort
            /\ cancel' = [s \in Streams |-> IF AbortsHandler(s) THEN "sent" ELSE cancel[s]]
            \* and its bridge queues are gone
            /\ queued' = [s \in Streams |-> IF Aborted(s) THEN 0 ELSE queued[s]]
            \* handler tasks stop in their own steps; revocations and finishes stay
            /\ UNCHANGED <<spinning, revoked, fin, handler>>

\* The code a stop of each kind carries. A refusal is busy, too large,
\* stalled or unknown (2 to 5); 4 stands for them all.
StopCode(why) == CASE why = "handled" -> IF FinishMode = "Handled" THEN 8 ELSE 7
                   [] why = "cancelled" -> 7
                   [] OTHER -> 4

\* The one stop code the opener's finish takes as its data taken.
HoldCode == IF FinishMode = "Handled" THEN 8 ELSE 7

\* The opener of an upload-only stream finishes it. A finish that goes out
\* before any stop arrives is only sent; one that meets a stop holds only on
\* the code a returned handler sends.
OpenerFinish(s) == /\ phase[s] # "idle"
                   \* it finishes once
                   /\ fin[s] = "none"
                   \* the outcome the pump reports
                   /\ fin' = [fin EXCEPT ![s] =
                        IF ~open[PeerOf[s]] THEN "failed"
                        ELSE IF stop[s] = "none" THEN "sent"
                        ELSE IF StopCode(stop[s]) = HoldCode THEN "ok" ELSE "failed"]
                   \* nothing else moves
                   /\ UNCHANGED <<phase, leased, kept, writing, spinning, open, revoked, down, edgeOpen, stop, handler, cancel, queued>>

\* Every step the system can take.
Next == \/ \E s \in Streams : \/ Unknown(s) \/ Arrive(s) \/ Busy(s)
                              \/ Handoff(s) \/ SpawnRefused(s)
                              \/ HandlerQueues(s) \/ PumpDrains(s)
                              \/ DropRequest(s) \/ BlockWrite(s) \/ Spin(s) \/ Yield(s)
                              \/ ReadFails(s) \/ Return(s)
                              \/ Deadline(s) \/ Cut(s) \/ HandlerStops(s) \/ EdgeExpires(s)
                              \/ OpenerFinish(s)
        \/ \E p \in Peers : Revoke(p)
        \/ EdgeCloses
        \/ Shutdown

\* The handler's own exits are fair: a finishing handler finishes,
\* synchronous work ends, a deadline fires, a closed connection is noticed,
\* an abort sent is delivered. Dropping the request, the edge's own deadline,
\* the edge closing, revocation and shutdown may never happen, so they get
\* no fairness.
Fairness == \A s \in Streams : /\ WF_vars(Return(s))
                               \* synchronous work eventually reaches an await
                               /\ WF_vars(Yield(s))
                               \* a deadline that can fire eventually does
                               /\ WF_vars(Deadline(s))
                               \* a closed connection is eventually noticed
                               /\ WF_vars(Cut(s))
                               \* an abort that can land eventually does
                               /\ WF_vars(HandlerStops(s))
                               \* a request that is read is eventually handed off
                               /\ WF_vars(Handoff(s))
                               \* or refused by an edge that takes no more work
                               /\ WF_vars(SpawnRefused(s))
                               \* a read on a dead connection eventually fails
                               /\ WF_vars(ReadFails(s))

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* Every variable holds a value of its kind.
INV_TypeOK == /\ phase \in [Streams -> Phases]
              \* room is held or not
              /\ leased \in [Streams -> BOOLEAN]
              \* a request is kept or not
              /\ kept \in [Streams -> BOOLEAN]
              \* a write is blocked or not
              /\ writing \in [Streams -> BOOLEAN]
              \* a handler is in synchronous code or not
              /\ spinning \in [Streams -> BOOLEAN]
              \* a connection is open or not
              /\ open \in [Peers -> BOOLEAN]
              \* a peer is revoked or not
              /\ revoked \in [Peers -> BOOLEAN]
              \* the node is down or not
              /\ down \in BOOLEAN
              \* the edge pool takes work or not
              /\ edgeOpen \in BOOLEAN
              \* each upload is stopped for a reason, or not yet
              /\ stop \in [Streams -> {"none", "handled", "cancelled", "refused"}]
              \* each finish has an outcome, or none yet
              /\ fin \in [Streams -> {"none", "sent", "ok", "failed"}]
              \* a handler task is absent, running, returned, stopped from outside, or cut when the edge's scope closes
              /\ handler \in [Streams -> {"none", "running", "returned", "stopped", "edge"}]
              \* an abort is unsent, on its way or seen
              /\ cancel \in [Streams -> {"none", "sent", "seen"}]
              \* each bridge direction holds a finite queue
              /\ queued \in [Streams -> Nat]

\* A stream reaches reading, a handler or a normal end only if its tag was registered.
INV_OnlyRegisteredServed == \A s \in Streams :
                              phase[s] \in {"reading", "serving", "ended"} => s \in Registered

\* No peer holds room for more requests than its share.
INV_ShareBound == \A p \in Peers : Cardinality(Held(p)) <= Share

\* Room is held only for a request still being read or still kept by its
\* handler, so a hung handler that let its request go locks nobody out.
INV_RoomIsTheRequest == \A s \in Streams : leased[s] => (phase[s] = "reading" \/ kept[s])

\* A revoked peer has no open connection, so its open streams are cut.
INV_RevokedIsCut == \A p \in Peers : revoked[p] => ~open[p]

\* Once the node is down, no stream is still being read or served.
INV_ShutdownLeavesNone == down => \A s \in Streams : phase[s] \notin {"reading", "serving", "lingering"}

\* No stream stays open once its cancel fired: the stream is reset at once,
\* even when its last write is blocked on an opener that does not read, or
\* its handler is busy in synchronous code.
INV_DeadlineResets == \A s \in Streams : phase[s] # "lingering"

\* A finish holds only on a stream whose handler returned: one the node
\* cancelled before the opener finished never reads as delivered.
INV_CancelFailsFinish == \A s \in Streams : fin[s] = "ok" => stop[s] = "handled"

\* A bounded bridge never queues more than its capacity.
INV_BridgeBounded == \A s \in Streams : queued[s] <= BridgeCapacity

\* A stream being served has a running handler task behind it.
INV_RequestNeedsHandler == \A s \in Streams : phase[s] = "serving" => handler[s] = "running"

\* A handler stopped from outside only after the endpoint fired its cancel,
\* at its deadline, on a closed connection or at shutdown. An edge cut is the
\* separate edge-stop case below, not a hidden protocol deadline.
INV_NoHiddenCut == \A s \in Streams : handler[s] = "stopped" => cancel[s] # "none"

\* An edge cut happens only once the edge stopped, never after a protocol
\* deadline or connection cut while the edge is still running.
INV_EdgeCutAtStop == \A s \in Streams : handler[s] = "edge" => ~edgeOpen

\* Every stream that is served eventually ends or is reset.
LIVE_HandlerEnds == \A s \in Streams : (phase[s] = "serving") ~> (phase[s] \in {"ended", "reset"})

\* An abort sent to a handler task eventually reaches it and stops it.
LIVE_CancelledHandlerStops == \A s \in Streams : cancel[s] = "sent" ~> handler[s] \in {"stopped", "edge"}

\* Every handler task that starts eventually returns or is stopped, and
\* gives back its room: none runs on after its serving task is gone.
LIVE_HandlerStops == \A s \in Streams : handler[s] = "running" ~> handler[s] \in {"returned", "stopped", "edge"}
====
