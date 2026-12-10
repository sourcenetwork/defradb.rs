-------------------------- MODULE IndexCreateOutput --------------------------
\* An index create request records its field order and directions. The HTTP
\* response carries its assigned ID, kind and fields both at the legacy top
\* level and in the kind config. The CLI prints that response unchanged.
\* No layer may discard those fields or turn a descending field into ascending.
\* Rust: crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::execute;
\* crates/entry-points/cli/src/commands/client/http_client/index.rs
\* HttpClient::index_create_description_with_build_mode;
\* crates/surfaces/http/src/handlers/index/go_description.rs
\* GoIndexDescription::serialize.
EXTENDS Naturals, Sequences
\* Each flag is a guard removed by one RED configuration.
CONSTANTS KeepId, KeepKind, KeepKindFields, KeepDirection
\* The request and the response are kept separately to detect lossy adapters.
VARIABLES phase, kind, requested, stored, response
\* All changing state, for stuttering and unchanged clauses.
vars == <<phase, kind, requested, stored, response>>
\* Ordered config carries directions; vector config carries names alone.
KindFields(fields) == IF kind = "ordered" THEN fields
                     \* Vector fields keep their names but have no sort direction.
                     ELSE <<fields[1].name, fields[2].name>>
\* Two distinct fields expose lost order as well as lost direction.
Init == /\ phase = "request"
        \* Each supported Go kind must keep its own configuration.
        /\ kind \in {"ordered", "vector"}
        \* The first requested field is ascending.
        /\ requested = <<[name |-> "a", descending |-> FALSE],
                          \* The second is descending, making a dropped flag observable.
                          [name |-> "b", descending |-> TRUE]>>
        \* Before parsing, the stored copy agrees with the request.
        /\ stored = requested
        \* No response exists yet; zero is not the assigned ID used below.
        /\ response = [id |-> 0, kind |-> "none", fields |-> <<>>, kindFields |-> <<>>]
\* Parsing and sending the fields must preserve each requested direction.
Create == /\ phase = "request"
          \* Correct parsing keeps the fields, while the mutant loses descending order.
          /\ stored' = IF KeepDirection THEN requested
                       \* The faulty request changes the second field to ascending.
                       ELSE <<[name |-> "a", descending |-> FALSE],
                              [name |-> "b", descending |-> FALSE]>>
          \* The index now has its stored definition.
          /\ phase' = "created"
          \* Parsing cannot change the kind or the original request.
          /\ UNCHANGED <<kind, requested, response>>
\* The response contains the server-assigned identifier and kind configuration.
Serve == /\ phase = "created"
         \* The server assigned ID 7 and returns the same kind and field order.
         /\ response' = [id |-> 7, kind |-> kind, fields |-> stored,
                          \* Omitting these fields reproduces the incomplete kind config.
                          kindFields |-> IF KeepKindFields THEN KindFields(stored) ELSE <<>>]
         \* The complete response is ready for the CLI.
         /\ phase' = "served"
         \* Serving a response cannot rewrite the stored index.
         /\ UNCHANGED <<kind, requested, stored>>
\* Printing the response must not normalize away its ID or kind data.
Print == /\ phase = "served"
         \* A lossy normalization can erase the ID even though the server returned it.
         /\ response' = [response EXCEPT !.id = IF KeepId THEN @ ELSE 0,
                                        \* Or it can lose the top-level kind tag.
                                        !.kind = IF KeepKind THEN @ ELSE "none"]
         \* The printed JSON is the caller's final response.
         /\ phase' = "printed"
         \* Printing must not affect the request or database definition.
         /\ UNCHANGED <<kind, requested, stored>>
\* One create, one response and one print form the request's path.
Next == Create \/ Serve \/ Print
\* Executions may also pause between steps.
Spec == Init /\ [][Next]_vars
\* A create request keeps the order and direction of every field.
INV_Directions == phase # "request" => stored = requested
\* The CLI retains the assigned ID and the original kind.
INV_Identity == phase = "printed" => response.id = 7 /\ response.kind = kind
\* The non-deprecated kind fields describe the same index as the legacy fields.
INV_KindFields == phase \in {"served", "printed"} => response.kindFields = KindFields(stored)
=============================================================================
