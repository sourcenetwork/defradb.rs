---- MODULE StreamHandlerContext ----
\* The story. A node assembles a stream protocol before the embedder's
\* handler exists. The endpoint owns a pending placeholder while streams may
\* already arrive. The placeholder looks for the real handler when the
\* stream's task runs: a stream handled before installation is reset, never
\* served; a stream that arrived earlier but is handled after installation is
\* served by the real handler. After assembly, the builder calls the
\* embedder's handler factory with a StreamContext that holds a weak-backed
\* NodeHandle and names the local peer. Someone (a handler's in-flight task,
\* or code the embedder runs) may hold a NodeHandle it took from the context.
\* The node has a stop flag: shutdown sets it, and so does dropping the node
\* (StopOnDrop), so the context and every held handle refuse once the node is
\* stopping or gone. Even if the embedder retains the P2P system, the node
\* closes the peer's scope through its weak reference on drop. This
\* ends the endpoint and frees the handler, on the node's own runtime or on
\* one the embedder gave it. A handler that instead keeps a strong Arc<Node>
\* forms a cycle, so the builder docs forbid it.
\*
\* What can happen: a stream arrives and is handled before or after handler
\* installation; the handler is built with the weak context, or it captures
\* the node strongly by other means; a NodeHandle is taken and held; the node
\* shuts down; the embedder drops its last node handle, with or without a
\* shutdown first.
\*
\* What must never happen: a stream reaches a handler that is not installed
\* (INV_ServedNeedsInstalledHandler); a stream nothing handled is acknowledged
\* as handled (INV_RefusedNotAcknowledged); the context gives out a usable node
\* handle once the node is shutting down or dropped (INV_ContextNeedsLiveNode);
\* a previously held handle starts a new request during or after teardown
\* (INV_HeldNeedsLiveNode); or dropping the node leaves a handler and node alive
\* (INV_DropFreesHandler).
\*
\* Code this models:
\*   crates/entry-points/defra-node/src/stream_protocols.rs NodeHandle,
\*     NodeHandle::is_shutdown, NodeHandle::execute_request, StopOnDrop,
\*     StreamContext, StreamContext::node, PendingStreamHandler::handle
\*     (refusing through defra-pinc's ProtocolRecvStream::refuse),
\*     BuilderStreamProtocol, DeferredStreamProtocol, BuiltStreamProtocol;
\*   crates/entry-points/defra-node/src/node_builder.rs
\*     NodeBuilder::with_stream_protocol_with, NodeBuilder::build;
\*   crates/entry-points/defra-node/src/lib.rs NodeState._stream_node_stop drops first;
\*   crates/entry-points/defra-node/src/assemble.rs NodeState.stream_node;
\*   crates/entry-points/defra-node/src/managed_p2p.rs ManagedP2PSystem::close_scope;
\*   crates/database/pinc/src/stream_protocols.rs InboundStream::local.
EXTENDS Naturals

CONSTANTS
  HandlerMode,    \* "Weak": handler uses the weak context; "CapturesNode": it also keeps the node strongly
  PendingMode,    \* "Reset": a stream handled before install is reset; "Serve" serves it anyway; "Acknowledge" says it was handled
  ContextMode,    \* "NoFilter" lets the context upgrade after stop.
  CheckHeld,      \* FALSE lets an old handle execute without checking stop.
  DropMode        \* "NoStop" misses the flag, "LateStop" sets it last, "LastPeer" waits for the final P2P reference.

VARIABLES
  peerRetained,   \* whether the embedder keeps a P2P system clone throughout the run
  nodeAlive,      \* whether the node has not yet started dropping its fields
  shuttingDown,   \* whether Node::shutdown has started
  stopFlag,       \* the shared flag NodeHandle::is_shutdown reads
  installed,      \* whether the real handler is installed
  handlerAlive,   \* whether the installed handler object is still alive
  handlerHoldsNode, \* whether a misbehaving handler keeps a strong Arc<Node>
  handleHeld,     \* whether someone holds a NodeHandle taken from the context
  outsideDropped, \* whether the embedder dropped its last outside node handle
  stream          \* the stream's state: none, arrived, reset, served, or acked (the opener was told its upload was handled, but nothing took it)

\* All the variables, for stuttering steps.
vars == <<peerRetained, nodeAlive, shuttingDown, stopFlag, installed, handlerAlive,
          handlerHoldsNode, handleHeld, outsideDropped, stream>>

\* Whether a NodeHandle can still be reached: the Weak upgrades while the node
\* lives, and a held handle stays reachable as long as it is held.
Reachable == nodeAlive \/ handleHeld

\* Whether the context gives out a usable node: it must be
\* reachable, the handler installed, and, unless the filter bug is planted,
\* the stop flag unset.
Upgrades == /\ installed \/ handleHeld
            /\ Reachable
            /\ (ContextMode = "NoFilter" \/ ~stopFlag)

\* A previous upgrade does not entitle its holder to start another request.
CanExecute == handleHeld /\ (~CheckHeld \/ ~stopFlag)

\* Nothing has happened yet: the node is assembled, no handler is installed,
\* and no stream has arrived.
Init == /\ peerRetained \in BOOLEAN  \* Explore both last-owner and retained-peer drops.
        /\ nodeAlive = TRUE
        /\ shuttingDown = FALSE
        /\ stopFlag = FALSE
        /\ installed = FALSE
        /\ handlerAlive = FALSE
        /\ handlerHoldsNode = FALSE
        /\ handleHeld = FALSE
        /\ outsideDropped = FALSE
        /\ stream = "none"

\* A stream arrives at the endpoint and is queued to the placeholder.
StreamArrives == /\ nodeAlive
                 /\ ~shuttingDown
                 /\ stream = "none"
                 /\ stream' = "arrived"
                 /\ UNCHANGED <<nodeAlive, shuttingDown, stopFlag, installed,
                                  handlerAlive, handlerHoldsNode, handleHeld,
                                  outsideDropped>>

\* The placeholder's task runs and loads the installed handler at that
\* moment: with one it serves the stream; without one it resets it in green,
\* while one bug serves it with no handler behind it and another returns as a
\* handler does, which tells the opener its upload was handled.
HandleStream == /\ nodeAlive
                /\ ~shuttingDown
                /\ stream = "arrived"
                /\ stream' = CASE installed \/ PendingMode = "Serve" -> "served"  \* The handler, or the bug, takes it.
                               [] ~installed /\ PendingMode = "Acknowledge" -> "acked"  \* The bug only returns.
                               [] OTHER -> "reset"  \* ProtocolRecvStream::refuse stops the upload as cancelled.
                /\ UNCHANGED <<nodeAlive, shuttingDown, stopFlag, installed,
                                 handlerAlive, handlerHoldsNode, handleHeld,
                                 outsideDropped>>

\* The builder installs the handler after the node is assembled. A handler
\* that captures the node strongly sets the cycle flag that the green
\* implementation avoids.
Install == /\ nodeAlive
           /\ ~shuttingDown
           /\ ~installed
           /\ ~outsideDropped
           /\ installed' = TRUE
           /\ handlerAlive' = TRUE
           /\ handlerHoldsNode' = (HandlerMode = "CapturesNode")
           /\ UNCHANGED <<nodeAlive, shuttingDown, stopFlag, handleHeld,
                            outsideDropped, stream>>

\* Someone takes a NodeHandle from the context while it gives one out, and
\* holds it.
TakeHandle == /\ installed
              /\ Upgrades
              /\ ~handleHeld
              /\ handleHeld' = TRUE
              /\ UNCHANGED <<nodeAlive, shuttingDown, stopFlag, installed,
                               handlerAlive, handlerHoldsNode, outsideDropped,
                               stream>>

\* The holder lets its NodeHandle go.
ReleaseHandle == /\ handleHeld
                 /\ handleHeld' = FALSE
                 /\ UNCHANGED <<nodeAlive, shuttingDown, stopFlag, installed,
                                  handlerAlive, handlerHoldsNode,
                                  outsideDropped, stream>>

\* Node::shutdown starts: it sets the stop flag and resets any open stream.
\* The node still owns its handler until it is dropped.
Shutdown == /\ nodeAlive
            /\ ~shuttingDown
            /\ shuttingDown' = TRUE
            /\ stopFlag' = TRUE
            /\ stream' = IF stream = "none" THEN "none" ELSE "reset"
            /\ UNCHANGED <<nodeAlive, installed, handlerAlive, handlerHoldsNode,
                             handleHeld, outsideDropped>>

\* The first field sets the flag before any other destructor can run. A cycle
\* prevents Rust from starting destruction at all.
BeginDrop == /\ nodeAlive /\ ~handlerHoldsNode  \* The last strong reference goes.
             /\ nodeAlive' = FALSE  \* A held request can race the remaining destructors.
             /\ stopFlag' = (stopFlag \/ DropMode \notin {"NoStop", "LateStop"})  \* Stop first.
             /\ UNCHANGED <<installed, handlerAlive, handlerHoldsNode, stream,  \* Fields still exist.
                             shuttingDown, handleHeld, outsideDropped>>  \* Drop has not returned.

\* Drop returns after field teardown, or immediately if a cycle kept the node alive.
DropNode == /\ ~outsideDropped /\ (~nodeAlive \/ handlerHoldsNode)
            /\ outsideDropped' = TRUE
            /\ IF handlerAlive /\ handlerHoldsNode
               THEN UNCHANGED <<nodeAlive, handlerAlive, handlerHoldsNode,
                                installed, stopFlag>>
               ELSE /\ nodeAlive' = FALSE
                    \* Only a missing node-owned close lets a retained peer keep the handler.
                    /\ handlerAlive' = (handlerAlive /\ peerRetained /\ DropMode = "LastPeer" /\ ~shuttingDown)
                    /\ handlerHoldsNode' = FALSE
                    /\ installed' = FALSE
                    /\ stopFlag' = (stopFlag \/ DropMode /= "NoStop")
            /\ stream' = IF stream = "none" THEN "none" ELSE "reset"
            /\ UNCHANGED <<shuttingDown, handleHeld>>

\* Every step the system can take.
Next == /\ UNCHANGED peerRetained  \* The embedder's choice stays fixed.
        /\ (StreamArrives \/ HandleStream \/ Install \/ TakeHandle \/ ReleaseHandle
            \/ Shutdown \/ BeginDrop \/ DropNode)  \* Field teardown may interleave with handles.

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK == /\ peerRetained \in BOOLEAN  \* Retained or not.
              /\ nodeAlive \in BOOLEAN
              /\ shuttingDown \in BOOLEAN
              /\ stopFlag \in BOOLEAN
              /\ installed \in BOOLEAN
              /\ handlerAlive \in BOOLEAN
              /\ handlerHoldsNode \in BOOLEAN
              /\ handleHeld \in BOOLEAN
              /\ outsideDropped \in BOOLEAN
              /\ stream \in {"none", "arrived", "reset", "served", "acked"}

\* A served stream has an installed, live handler behind it; the placeholder
\* resets streams it handles before installation instead of serving them.
INV_ServedNeedsInstalledHandler == stream = "served" => installed /\ handlerAlive

\* An opener is never told that an upload no handler took was handled.
INV_RefusedNotAcknowledged == stream /= "acked"

\* The context only gives out a usable node while the node
\* is alive and not shutting down.
INV_ContextNeedsLiveNode == Upgrades => nodeAlive /\ ~shuttingDown

\* A held handle cannot start a request after shutdown or field teardown begins.
INV_HeldNeedsLiveNode == CanExecute => nodeAlive /\ ~shuttingDown

\* Dropping the outside node handle frees both the node and its handler when the
\* handler does not keep the node strongly.
INV_DropFreesHandler == outsideDropped => ~nodeAlive /\ ~handlerAlive
====
