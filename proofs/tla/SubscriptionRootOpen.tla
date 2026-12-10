------------------------ MODULE SubscriptionRootOpen ------------------------
\* A client registers a subscription, then its root is checked before any
\* query runs. Collections, including underscore-prefixed names, and _commits
\* may open. Query-only roots must send a GraphQL error through the stream,
\* not an HTTP error envelope, and complete without running a query.
\* Rust: crates/engine/query/src/subscription.rs root_shape;
\* crates/database/db/src/stream/delivery/graphql.rs graphql;
\* crates/surfaces/http/src/handlers/graphql/query.rs graphql_transactional, graphql_sse.
\* Each constant removes one of the checks for a RED counterexample.
CONSTANTS CheckShape, AllowUnderscore, RejectEncrypted, StreamError, QueryGateFirst
\* These stand for syntactic root classes, not collection authorization.
Roots == {"collection", "underscoreCollection", "commits", "aggregate",
          "system", "encrypted", "introspection"}
\* These roots can be scoped to a changed document or commit.
Supported(root) == root \in {"collection", "underscoreCollection", "commits"}
\* The guard-removal configurations reproduce the rejected or missed class.
Accepted(root) == IF ~CheckShape THEN TRUE
                  ELSE IF root = "underscoreCollection" THEN AllowUnderscore
                  ELSE IF root = "encrypted" THEN ~RejectEncrypted
                  ELSE Supported(root)
\* The response and whether the query executor was called are recorded.
VARIABLES root, phase, frame, envelope, ran
\* All changing state, for stuttering and unchanged clauses.
vars == <<root, phase, frame, envelope, ran>>
\* Every root class starts as a new subscription request.
Init == /\ root \in Roots
        /\ phase = "asked"
        /\ frame = "none"
        /\ envelope = "none"
        /\ ran = FALSE
\* A query-only encrypted-field gate must not preempt SSE root validation.
Register == /\ phase = "asked"
            /\ IF QueryGateFirst /\ root = "encrypted"
                  THEN /\ phase' = "done"
                       /\ frame' = "error"
                       /\ envelope' = "http"
                  ELSE /\ phase' = "registered"
                       /\ UNCHANGED <<frame, envelope>>
            /\ UNCHANGED <<root, ran>>
\* Validation refuses unsupported shapes before invoking the open check.
Validate == /\ phase = "registered"
            /\ IF Accepted(root)
                  THEN /\ phase' = "checked"
                       /\ UNCHANGED <<frame, envelope>>
                  ELSE /\ phase' = "done"
                       /\ frame' = "error"
                       /\ envelope' = IF StreamError THEN "graphql" ELSE "http"
            /\ UNCHANGED <<root, ran>>
\* A valid shape runs the ordinary open check before reporting readiness.
Open == /\ phase = "checked"
        /\ phase' = "open"
        /\ frame' = "ready"
        /\ ran' = TRUE
        /\ UNCHANGED <<root, envelope>>
\* The model covers root checking; query authorization has its own open model.
Next == Register \/ Validate \/ Open
\* A completed step or no change at all forms an execution.
Spec == Init /\ [][Next]_vars
\* An unsupported root never invokes a query or reports an open stream.
INV_SupportedOnly == ~Supported(root) => ~ran /\ phase # "open"
\* A legal collection name is not refused just because it begins with '_'.
INV_LegalCollection == Supported(root) => frame # "error"
\* Root refusal uses the same GraphQL frame as other subscription errors.
INV_GraphqlError == frame = "error" => envelope = "graphql"
=============================================================================
