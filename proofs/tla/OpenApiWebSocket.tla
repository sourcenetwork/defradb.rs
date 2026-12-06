---- MODULE OpenApiWebSocket ----
\* A document builder may start with a success response for a regular route.
\* When it publishes the WebSocket entry, a reader must see only 501 and the
\* default error. The WebSocket handler has no successful response.
\* Rust: crates/surfaces/http/src/openapi.rs operation and responses_for.

CONSTANT RemoveSuccess  \* Whether the builder drops the generic 200 for WebSocket.
VARIABLES published, keys  \* Whether a reader can see the entry, and its response keys.

\* The entry starts unpublished with generic response keys.
Init == /\ published = FALSE
        /\ keys = {"200", "default"}

\* Publish the entry once. The builder adds 501 to whatever keys the
\* operation already had, and with the guard active it also removes 200,
\* which is what the code does to the responses `operation()` produced.
Publish == /\ ~published
           /\ published' = TRUE
           /\ keys' = IF RemoveSuccess THEN (keys \ {"200"}) \cup {"501"}
                      ELSE keys \cup {"501"}

\* The builder may publish once, then the visible entry is stable.
Spec == Init /\ [][Publish]_<<published, keys>>

\* A visible WebSocket entry promises exactly the refusal and default error.
WebSocketResponses == published => keys = {"501", "default"}
====
