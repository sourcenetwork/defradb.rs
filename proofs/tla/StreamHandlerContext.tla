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
\* (INV_ServedNeedsInstalledHandler); the context gives out a usable node
\* handle once the node is shutting down or dropped (INV_ContextNeedsLiveNode);
\* or dropping the node leaves a correctly built handler and node alive
\* (INV_DropFreesHandler).
\*
\* Code this models:
\*   crates/entry-points/defra-node/src/stream_protocols.rs NodeHandle,
\*     NodeHandle::is_shutdown, NodeHandle::execute_request, StopOnDrop,
\*     StreamContext, StreamContext::node, PendingStreamHandler::handle,
\*     BuilderStreamProtocol, DeferredStreamProtocol, BuiltStreamProtocol;
\*   crates/entry-points/defra-node/src/node_builder.rs
\*     NodeBuilder::with_stream_protocol_with, NodeBuilder::build;
\*   crates/entry-points/defra-node/src/assemble.rs Node.stream_node,
\*     Node._stream_node_stop;
\*   crates/entry-points/defra-node/src/managed_p2p.rs ManagedP2PSystem::close_scope;
\*   crates/database/pinc/src/stream_protocols.rs InboundStream::local.
EXTENDS Naturals

CONSTANTS
  HandlerMode,    \* "Weak": handler uses the weak context; "CapturesNode": it also keeps the node strongly
  PendingMode,    \* "Reset": a stream handled before install is reset; "Serve": the bug serves it anyway
  ContextMode,    \* "Filter": node() and held handles check the stop flag; "NoFilter": the bug skips that check
  DropMode        \* "NoStop" misses the flag; "LastPeer" waits for the final P2P reference.

VARIABLES
  nodeAlive,      \* whether the assembled node still exists
  shuttingDown,   \* whether Node::shutdown has started
  stopFlag,       \* the shared flag NodeHandle::is_shutdown reads
  installed,      \* whether the real handler is installed
  handlerAlive,   \* whether the installed handler object is still alive
  handlerHoldsNode, \* whether a misbehaving handler keeps a strong Arc<Node>
  handleHeld,     \* whether someone holds a NodeHandle taken from the context
  outsideDropped, \* whether the embedder dropped its last outside node handle
  stream          \* the stream's state: none, arrived, reset or served

\* All the variables, for stuttering steps.
vars == <<nodeAlive, shuttingDown, stopFlag, installed, handlerAlive,
          handlerHoldsNode, handleHeld, outsideDropped, stream>>

\* Whether a NodeHandle can still be reached: the Weak upgrades while the node
\* lives, and a held handle stays reachable as long as it is held.
Reachable == nodeAlive \/ handleHeld

\* Whether the context (or a held handle) gives out a usable node: it must be
\* reachable, the handler installed, and, unless the filter bug is planted,
\* the stop flag unset.
Upgrades == /\ installed \/ handleHeld
            /\ Reachable
            /\ (ContextMode = "NoFilter" \/ ~stopFlag)

\* Nothing has happened yet: the node is assembled, no handler is installed,
\* and no stream has arrived.
Init == /\ nodeAlive = TRUE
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
\* while the bug serves it with no handler behind it.
HandleStream == /\ nodeAlive
                /\ ~shuttingDown
                /\ stream = "arrived"
                /\ stream' = IF installed \/ PendingMode = "Serve"
                             THEN "served" ELSE "reset"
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

\* The embedder drops its last outside handle to the node. With the weak
\* context the node goes, StopOnDrop sets the stop flag (unless the drop bug
\* is planted), and closing the peer's scope frees the handler. In the buggy
\* strong cycle the handler keeps the node alive, so the drop frees neither.
DropNode == /\ ~outsideDropped
            /\ outsideDropped' = TRUE
            /\ IF handlerAlive /\ handlerHoldsNode
               THEN UNCHANGED <<nodeAlive, handlerAlive, handlerHoldsNode,
                                installed, stopFlag>>
               ELSE /\ nodeAlive' = FALSE
                    /\ handlerAlive' = (handlerAlive /\ DropMode = "LastPeer" /\ ~shuttingDown)
                    \* The retained P2P handle cannot postpone closing the peer's scope.
                    /\ handlerHoldsNode' = FALSE
                    /\ installed' = FALSE
                    /\ stopFlag' = (stopFlag \/ DropMode /= "NoStop")
            /\ stream' = IF stream = "none" THEN "none" ELSE "reset"
            /\ UNCHANGED <<shuttingDown, handleHeld>>

\* Every step the system can take.
Next == StreamArrives \/ HandleStream \/ Install \/ TakeHandle \/ ReleaseHandle
        \/ Shutdown \/ DropNode

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK == /\ nodeAlive \in BOOLEAN
              /\ shuttingDown \in BOOLEAN
              /\ stopFlag \in BOOLEAN
              /\ installed \in BOOLEAN
              /\ handlerAlive \in BOOLEAN
              /\ handlerHoldsNode \in BOOLEAN
              /\ handleHeld \in BOOLEAN
              /\ outsideDropped \in BOOLEAN
              /\ stream \in {"none", "arrived", "reset", "served"}

\* A served stream has an installed, live handler behind it; the placeholder
\* resets streams it handles before installation instead of serving them.
INV_ServedNeedsInstalledHandler == stream = "served" => installed /\ handlerAlive

\* The context, or a held handle, only gives out a usable node while the node
\* is alive and not shutting down.
INV_ContextNeedsLiveNode == Upgrades => nodeAlive /\ ~shuttingDown

\* Dropping the outside node handle frees both the node and its handler when the
\* handler does not keep the node strongly.
INV_DropFreesHandler == outsideDropped => ~nodeAlive /\ ~handlerAlive
====
