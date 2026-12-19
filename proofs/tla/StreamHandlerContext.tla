---- MODULE StreamHandlerContext ----
\* The story. A node assembles a stream protocol before the embedder's
\* handler exists. The endpoint owns a pending placeholder while streams may
\* already arrive. A stream that arrives before installation is reset by the
\* placeholder, never served. After assembly, the builder calls the embedder's
\* handler factory with a StreamContext that holds a weak-backed NodeHandle
\* and names the local peer. The handler is installed and is freed with the
\* node when the node is dropped or shut down. A handler that instead keeps a
\* strong Arc<Node> forms a cycle, so the builder docs forbid it.
\*
\* What can happen: a stream arrives before or after handler installation;
\* the handler is built with the weak context, or it captures the node
\* strongly by other means; the node shuts down and its outside owner drops
\* the remaining handle.
\*
\* What must never happen: a pre-install stream reaches a handler
\* (INV_ServedNeedsInstalledHandler); the weak context upgrades after the node
\* has shut down (INV_ContextNeedsLiveNode); or dropping the outside node
\* handle leaves a correctly built handler and node alive
\* (INV_DropFreesHandler).
\*
\* Code this models:
\*   crates/entry-points/defra-node/src/stream_protocols.rs NodeHandle,
\*     StreamContext, StreamContext::node, PendingStreamHandler,
\*     BuilderStreamProtocol, DeferredStreamProtocol, BuiltStreamProtocol;
\*   crates/entry-points/defra-node/src/node_builder.rs
\*     NodeBuilder::with_stream_protocol_with, NodeBuilder::build;
\*   crates/entry-points/defra-node/src/assemble.rs Node.stream_node;
\*   crates/database/pinc/src/stream_protocols.rs InboundStream::local.
EXTENDS Naturals

CONSTANTS
  HandlerMode,    \* "Weak": handler uses the weak context; "CapturesNode": it also keeps the node strongly
  PendingMode     \* "Reset": normal pre-install reset; "Serve": the bug serves a pre-install stream

VARIABLES
  nodeAlive,      \* whether the assembled node still exists
  shuttingDown,   \* whether Node::shutdown has started
  installed,      \* whether the real handler is installed
  handlerAlive,   \* whether the installed handler object is still alive
  handlerHoldsNode, \* whether a misbehaving handler keeps a strong Arc<Node>
  outsideDropped, \* whether the embedder dropped its last outside node handle
  contextUpgrades, \* whether StreamContext::node currently returns a handle
  stream          \* the stream's state: none, pending, reset or served

\* All the variables, for stuttering steps.
vars == <<nodeAlive, shuttingDown, installed, handlerAlive, handlerHoldsNode,
          outsideDropped, contextUpgrades, stream>>

\* Nothing has happened yet: the node is assembled, no handler is installed,
\* and no stream has arrived.
Init == /\ nodeAlive = TRUE
        /\ shuttingDown = FALSE
        /\ installed = FALSE
        /\ handlerAlive = FALSE
        /\ handlerHoldsNode = FALSE
        /\ outsideDropped = FALSE
        /\ contextUpgrades = FALSE
        /\ stream = "none"

\* A stream arrives at the endpoint. Before installation it sees the pending
\* placeholder; after installation it reaches the served path.
StreamArrives == /\ nodeAlive
                 /\ ~shuttingDown
                 /\ stream = "none"
                 /\ stream' = IF installed THEN "served" ELSE "pending"
                 /\ UNCHANGED <<nodeAlive, shuttingDown, installed, handlerAlive,
                                  handlerHoldsNode, outsideDropped, contextUpgrades>>

\* The pending placeholder handles a stream that arrived before installation:
\* in green it resets the stream, never handing it to a handler; the bug serves
\* it without an installed handler.
PendingHandles == /\ nodeAlive
                  /\ ~shuttingDown
                  /\ stream = "pending"
                  /\ ~installed
                  /\ stream' = IF PendingMode = "Reset" THEN "reset" ELSE "served"
                  /\ UNCHANGED <<nodeAlive, shuttingDown, installed, handlerAlive,
                                   handlerHoldsNode, outsideDropped, contextUpgrades>>

\* The builder installs the handler after the node is assembled. The weak
\* context now upgrades while the node lives. A handler that captures the node
\* strongly sets the cycle flag that the green implementation avoids.
Install == /\ nodeAlive
           /\ ~shuttingDown
           /\ ~installed
           /\ ~outsideDropped
           /\ installed' = TRUE
           /\ handlerAlive' = TRUE
           /\ handlerHoldsNode' = (HandlerMode = "CapturesNode")
           /\ contextUpgrades' = TRUE
           /\ UNCHANGED <<nodeAlive, shuttingDown, outsideDropped, stream>>

\* Node::shutdown starts. The weak context stops upgrading at once, and any
\* open stream is reset. The node still owns its handler until it is dropped.
Shutdown == /\ nodeAlive
            /\ ~shuttingDown
            /\ shuttingDown' = TRUE
            /\ contextUpgrades' = FALSE
            /\ stream' = IF stream = "none" THEN "none" ELSE "reset"
            /\ UNCHANGED <<nodeAlive, installed, handlerAlive, handlerHoldsNode,
                             outsideDropped>>

\* The embedder drops its last outside handle to the node. With the weak
\* context the node and its handler go together. In the buggy strong cycle the
\* handler keeps the node alive, so the drop cannot free either one.
DropNode == /\ ~outsideDropped
            /\ outsideDropped' = TRUE
            /\ IF handlerAlive /\ handlerHoldsNode
               THEN /\ nodeAlive' = TRUE
                    /\ handlerAlive' = TRUE
                    /\ handlerHoldsNode' = TRUE
                    /\ installed' = installed
                    /\ shuttingDown' = shuttingDown
                    /\ contextUpgrades' = contextUpgrades
               ELSE /\ nodeAlive' = FALSE
                    /\ handlerAlive' = FALSE
                    /\ handlerHoldsNode' = FALSE
                    /\ installed' = FALSE
                    /\ shuttingDown' = FALSE
                    /\ contextUpgrades' = FALSE
            /\ stream' = IF stream = "served" THEN "reset" ELSE stream

\* Every step the system can take.
Next == StreamArrives \/ PendingHandles \/ Install \/ Shutdown \/ DropNode

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK == /\ nodeAlive \in BOOLEAN
              /\ shuttingDown \in BOOLEAN
              /\ installed \in BOOLEAN
              /\ handlerAlive \in BOOLEAN
              /\ handlerHoldsNode \in BOOLEAN
              /\ outsideDropped \in BOOLEAN
              /\ contextUpgrades \in BOOLEAN
              /\ stream \in {"none", "pending", "reset", "served"}

\* A served stream has an installed, live handler behind it; the placeholder
\* resets pre-install streams instead of serving them.
INV_ServedNeedsInstalledHandler == stream = "served" => installed /\ handlerAlive

\* The weak context only upgrades while the node is alive and not shutting down.
INV_ContextNeedsLiveNode == contextUpgrades => nodeAlive /\ ~shuttingDown

\* Dropping the outside node handle frees both the node and its handler when the
\* handler does not keep the node strongly.
INV_DropFreesHandler == outsideDropped => ~nodeAlive /\ ~handlerAlive
====
