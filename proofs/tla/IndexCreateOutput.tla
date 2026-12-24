-------------------------- MODULE IndexCreateOutput --------------------------
\* An index create request records its field order and directions. The HTTP
\* response carries its assigned ID, kind and fields both at the legacy top
\* level and in the kind config. The CLI prints that response unchanged.
\* No layer may discard those fields or turn a descending field into ascending.
\* This models ordered and vector creation through the CLI. Full-text
\* creation is not exposed by that command; its HTTP-only wire shape is
\* checked by the dynamic full-text create scenario.
\* Rust: crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::execute;
\* crates/entry-points/cli/src/commands/client/http_client/index.rs
\* HttpClient::index_create_description_with_build_mode;
\* crates/surfaces/http/src/handlers/index/go_description.rs
\* GoIndexDescription::serialize.
\* Stored fields pass through handlers/index/go_api.rs go_create_index and
\* index_adapter.rs IndexAdapter::create_index. Listed descriptions use
\* handlers/index/go_description.rs serialize_listed_description.
EXTENDS Naturals, Sequences
\* Each flag is a guard removed by one RED configuration.
CONSTANTS KeepId, KeepKind, KeepKindFields, KeepDirection, KeepListingShape, KeepTopFields
\* The request and the response are kept separately to detect lossy adapters.
VARIABLES phase, kind, requested, stored, response, listing
\* All changing state, for stuttering and unchanged clauses.
vars == <<phase, kind, requested, stored, response, listing>>
\* Ordered config carries directions; vector config carries names alone.
KindFields(fields) == IF kind = "ordered" THEN fields
                     \* Vector fields keep their names but have no sort direction.
                     ELSE [i \in 1..Len(fields) |-> fields[i].name]
\* Two distinct fields expose lost order as well as lost direction.
Init == /\ phase = "request"
        \* Each kind this CLI command can create keeps its own configuration.
        /\ kind \in {"ordered", "vector"}
        \* The first requested field is ascending.
        /\ requested = IF kind = "ordered"
                       THEN <<[name |-> "a", descending |-> FALSE],
                          \* The second is descending, making a dropped flag observable.
                               [name |-> "b", descending |-> TRUE]>>
                       \* A vector index covers one field without a direction.
                       ELSE <<[name |-> "vector", descending |-> FALSE]>>
        \* Before parsing, the stored copy agrees with the request.
        /\ stored = requested
        \* No response exists yet; zero is not the assigned ID used below.
        /\ response = [id |-> 0, kind |-> "none", fields |-> <<>>, kindFields |-> <<>>]
        \* No listing is served before the index exists.
        /\ listing = [fields |-> <<>>, kindFields |-> <<>>]
\* Parsing and sending the fields must preserve each requested direction.
Create == /\ phase = "request"
          \* Correct parsing keeps the fields, while the mutant loses descending order.
          /\ stored' = IF KeepDirection THEN requested
                       \* A lossy adapter discards every requested direction.
                       ELSE [i \in 1..Len(requested) |->
                               [name |-> requested[i].name, descending |-> FALSE]]
          \* The index now has its stored definition.
          /\ phase' = "created"
          \* Parsing cannot change the kind or the original request.
          /\ UNCHANGED <<kind, requested, response, listing>>
\* The response contains the server-assigned identifier and kind configuration.
Serve == /\ phase = "created"
         \* The server assigned ID 7 and returns the same kind and field order.
         /\ response' = [id |-> 7, kind |-> kind, fields |-> stored,
                          \* Omitting these fields reproduces the incomplete kind config.
                          kindFields |-> IF KeepKindFields THEN KindFields(stored) ELSE <<>>]
         \* The complete response is ready for the CLI.
         /\ phase' = "served"
         \* Serving a response cannot rewrite the stored index.
         /\ UNCHANGED <<kind, requested, stored, listing>>
\* Printing the response must not normalize away its ID or kind data.
Print == /\ phase = "served"
         \* A lossy normalization can erase the ID even though the server returned it.
         /\ response' = [response EXCEPT !.id = IF KeepId THEN @ ELSE 0,
                                        \* Or it can lose the top-level kind tag.
                                        !.kind = IF KeepKind THEN @ ELSE "none",
                                        \* Dropping the legacy top-level list must also be observable.
                                        !.fields = IF KeepTopFields THEN @ ELSE <<>>]
         \* The printed JSON is the caller's final response.
         /\ phase' = "printed"
         \* Printing must not affect the request or database definition.
         /\ UNCHANGED <<kind, requested, stored, listing>>
\* Listing reads the stored directions but keeps its existing configuration shape.
List == /\ phase = "printed"
        \* The faulty serializer reuses the create-only kind fields in a listing.
        /\ listing' = [fields |-> stored,
                       kindFields |-> IF KeepListingShape THEN <<>> ELSE KindFields(stored)]
        \* The list response completes the round trip from request to storage.
        /\ phase' = "listed"
        \* Reading the list changes neither the definition nor the create response.
        /\ UNCHANGED <<kind, requested, stored, response>>
\* A create, its response, CLI printing and a subsequent listing form the path.
Next == Create \/ Serve \/ Print \/ List
\* Executions may also pause between steps.
Spec == Init /\ [][Next]_vars
\* A create request keeps the order and direction of every field.
INV_Directions == phase # "request" => stored = requested
\* The CLI retains the assigned ID and the original kind.
INV_Identity == phase \in {"printed", "listed"} => response.id = 7 /\ response.kind = kind
\* The non-deprecated kind fields describe the same index as the legacy fields.
INV_KindFields == phase \in {"served", "printed", "listed"} => response.kindFields = KindFields(stored)
\* Printing retains the complete top-level field list in its stored order.
INV_TopFields == phase \in {"printed", "listed"} => response.fields = stored
\* Listing retains stored fields without adopting create-only configuration fields.
INV_Listing == phase = "listed" => listing.fields = requested /\ listing.kindFields = <<>>
=============================================================================
