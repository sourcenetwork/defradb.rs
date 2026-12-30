--------------------------- MODULE HttpHeaderDefaults ---------------------------
\* An HTTP client can supply several defaults for one name and override a different name.
\* Default values must never be dropped or reordered, appended to an explicit list or lost on an unrelated field.
\* Rust: crates/building-blocks/net/src/http/client.rs execute, default_headers
EXTENDS Sequences                                                    \* Preserve list order and duplicates.
CONSTANT Fault                                                        \* Mutations change just one merge rule.
VARIABLES phase, sent, accept, client                                   \* Track the caller's list and the two outgoing fields.
vars == <<phase, sent, accept, client>>                                 \* Observe all state after merging.
Defaults == <<"json", "plain">>                                        \* Two ordered preferences for a single header name.
Init == /\ phase = "start"                                            \* The client has not supplied defaults yet.
        /\ sent \in {<<>>, <<"html">>, <<"html", "xml">>}              \* Include both absent and repeated request values.
        /\ accept = sent                                               \* Start from the explicit request only.
        /\ client = <<>>                                               \* An independent header needs its default.
Next == /\ phase = "start"                                            \* Merge once for this request.
        /\ phase' = "done"                                            \* The receiver can now read both lists.
        /\ UNCHANGED sent                                              \* Record the original override separately.
        /\ accept' = CASE accept # <<>> /\ Fault = "mix" -> accept \o Defaults  \* Leak defaults past an explicit override.
                        [] accept # <<>> -> accept                      \* Respect all explicit values.
                        [] Fault = "drop" -> <<"json">>                \* Treat the first default as a request override.
                        [] Fault = "reverse" -> <<"plain", "json">>    \* Change preference order.
                        [] OTHER -> Defaults                           \* Copy every absent name's complete list.
        /\ client' = IF sent # <<>> /\ Fault = "skip" THEN <<>> ELSE <<"net">>  \* The other name is independent.
\* Each outgoing name must contain exactly one complete source list, preserving order.
INV_Headers == phase = "done" =>                                      \* Check what the server receives.
    /\ accept = IF sent = <<>> THEN Defaults ELSE sent                  \* The caller overrides by name, not position.
    /\ client = <<"net">>                                              \* An unrelated default must always survive.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
