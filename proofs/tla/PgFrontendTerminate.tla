--------------------------- MODULE PgFrontendTerminate ---------------------------
\* A PostgreSQL client sends Terminate but leaves its write side open while waiting for EOF.
\* The listener must never wait for another message or send a reply to Terminate.
\* Closing a prepared statement must never end an otherwise usable connection.
\* Rust: crates/database/pg-compat/src/wire/process.rs run
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, message, result                          \* Track one request and the observable outcome.
vars == <<phase, message, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ message \in {"terminate", "close"}                    \* The driver leaves its write side open.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<message>>                                \* The same request supplies the answer.
        /\ result' = IF message = "terminate"                      \* Decide before waiting for a second frame.
                       THEN <<Fault = "wait", Fault = "reply">>   \* No more reads and no reply for Terminate.
                       ELSE <<Fault # "close", TRUE>>              \* Acknowledge a statement Close, then read again.
\* The two booleans indicate whether the server reads again and whether it replies.
INV_EndOfStream == phase = "done" =>                         \* Only a finished request has a result.
    result = IF message = "close" THEN <<TRUE, TRUE>> ELSE <<FALSE, FALSE>> \* Only a statement Close keeps the socket usable.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
