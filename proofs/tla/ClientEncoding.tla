--------------------------- MODULE ClientEncoding ---------------------------
\* A PostgreSQL client names the encoding it will use for text.
\* A missing setting or supported alias must not block a UTF8 session or advertise the wrong encoding.
\* An unsupported value must never reach readiness. Its fatal error must report SQLSTATE 22023
\* and close the connection without a ReadyForQuery message.
\* Rust: crates/database/pg-compat/src/handler/auth.rs
\* `on_startup`
\* Rust: crates/database/pg-compat/src/wire/process.rs
\* `report`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, request, result                          \* Track one request and the observable outcome.
vars == <<phase, request, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ request \in {"absent", "UTF8", "UTF-8", "unicode", "unknown"} \* The server supports only UTF-8.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<request>>                                \* The same request supplies the answer.
        /\ result' = IF request = "unknown" /\ Fault # "fallback" THEN  \* An unsupported name ends the startup exchange.
                         <<IF Fault = "code" THEN "XX000" ELSE "22023", Fault = "ready", Fault # "open">> \* Observe the refusal, readiness and closure.
                     ELSE IF (Fault = "missing" /\ request = "absent") \/ (Fault = "alias" /\ request = "UTF-8") \/ (Fault = "case" /\ request = "unicode") \* A mistaken spelling check denies a valid connection.
                          THEN <<"22023", FALSE, TRUE>>            \* End a refused session.
                          ELSE <<IF Fault = "echo" THEN request ELSE "UTF8", TRUE, FALSE>> \* Report the encoding actually used.
\* Startup reports one canonical encoding or refuses before readiness and disconnects.
INV_Startup == phase = "done" =>                         \* Only a finished request has a result.
    result = IF request = "unknown" THEN <<"22023", FALSE, TRUE>> \* Unsupported means no ReadyForQuery before close.
             ELSE <<"UTF8", TRUE, FALSE>>                         \* Every admitted session reports UTF8.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
