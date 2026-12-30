--------------------------- MODULE HttpDeclaredLength ---------------------------
\* An HTTP reader can inspect a declared total before and after consuming bytes.
\* The total must never shrink with reads, disappear on HEAD or appear from an undeclared body.
\* Rust: crates/building-blocks/net/src/http/response.rs content_length, chunk
EXTENDS Integers                                                     \* Count bytes across all splits of a short body.
CONSTANT Fault                                                        \* A red run corrupts one source of the reported length.
VARIABLES phase, kind, left, result                                    \* Keep header choice separate from bytes remaining.
vars == <<phase, kind, left, result>>                                  \* The report is visible at every read position.
Declared(k) == CASE k = "chunked" -> -1                        \* A negative sentinel marks an absent length.
                 [] k = "zero" -> 0                                   \* A declared zero is not absence.
                 [] OTHER -> 3                                       \* GET and HEAD declare three bytes.
Report(k, n) == CASE k = "get" /\ Fault = "hint" -> n                 \* Substitute the mutable size hint.
                  [] k = "head" /\ Fault = "body" -> 0                \* Confuse an empty HEAD body with a zero declaration.
                  [] k = "chunked" /\ Fault = "guess" -> n            \* Guess a missing total from remaining data.
                  [] k = "zero" /\ Fault = "omit" -> -1        \* Drop a real zero.
                  [] OTHER -> Declared(k)                             \* Preserve the header across every read.
Init == /\ kind \in {"get", "head", "zero", "chunked"}                \* Select one response shape.
        /\ phase = "reading"                                          \* Inspect the original total first.
        /\ left = IF kind \in {"get", "chunked"} THEN 3 ELSE 0          \* HEAD has no payload.
        /\ result = Report(kind, left)                                 \* Report before the first chunk.
Next == /\ phase = "reading"                                         \* Stop once EOF has been observed.
        /\ UNCHANGED kind                                             \* The server cannot change the declaration.
        /\ IF left = 0 THEN /\ phase' = "done"                        \* Observe EOF even on a bodyless response.
                             /\ left' = 0                              \* No bytes remain.
                       ELSE /\ phase' = "reading"                     \* Another chunk can arrive.
                            /\ left' \in 0..(left - 1)                  \* Any nonempty chunk up to the entire remainder.
        /\ result' = Report(kind, left')                               \* Check again after each frame and EOF.
\* The reported total must match the declaration at every step, not merely at EOF.
INV_Total == result = Declared(kind)                                   \* Missing, zero and positive totals stay distinct.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
