------------------------ MODULE SubscriptionRootOpen ------------------------
\* A client registers a subscription, then its root is checked before any
\* query runs. Collections, including underscore-prefixed names, and _commits
\* may open. Query-only roots must send a GraphQL error through the stream,
\* not an HTTP error envelope, and complete without running a query. A request
\* without exactly one expanded root keeps its plain JSON parse-error response.
\* Rust: crates/engine/query/src/subscription.rs root_shape;
\* crates/engine/query/src/subscription/operation_kind.rs selected_operation_is_subscription_with_limits;
\* crates/engine/query/src/query_parse/validation.rs validate_select_collection;
\* crates/database/db/src/stream/delivery/graphql.rs graphql;
\* crates/surfaces/http/src/handlers/graphql/query.rs graphql_transactional, graphql_sse.
\* Each constant removes one of the checks for a RED counterexample.
CONSTANTS CheckShape, AllowUnderscore, RejectEncrypted, StreamError, QueryGateFirst,
          \* Schema lookup, syntax-only routing, and binding an underscore name.
          CheckCollection, SyntaxRoute, BindUnderscore, CheckRootCount
\* These stand for syntactic root classes, not collection authorization.
Roots == {"collection", "underscoreCollection", "commits", "aggregate",
          "system", "encrypted", "introspection", "unknownUnderscore", "join",
          "similarity", "multiple", "empty"}
\* An expanded selection with zero or several fields cannot open a stream.
InvalidRootCount(root) == root \in {"multiple", "empty"}
\* These roots can be scoped to a changed document or commit.
Supported(root) == root \in {"collection", "underscoreCollection", "commits"}
\* The guard-removal configurations reproduce the rejected or missed class.
Accepted(root) == IF ~CheckShape THEN TRUE
                  ELSE IF root = "underscoreCollection" THEN AllowUnderscore
                  ELSE IF root = "encrypted" THEN ~RejectEncrypted
                  \* A name outside the reserved roots must still exist in the schema.
                  ELSE IF root = "unknownUnderscore" THEN ~CheckCollection
                  ELSE Supported(root)
\* The response and whether the query executor was called are recorded.
VARIABLES root, phase, frame, envelope, ran, filter, eventRan
\* All changing state, for stuttering and unchanged clauses.
vars == <<root, phase, frame, envelope, ran, filter, eventRan>>
\* Every root class starts as a new subscription request.
Init == /\ root \in Roots
        /\ phase = "asked"
        /\ frame = "none"
        /\ envelope = "none"
        /\ ran = FALSE
        \* No collection is bound and no unrelated update has run yet.
        /\ filter = FALSE
        /\ eventRan = FALSE
\* A query-only encrypted-field gate must not preempt SSE root validation.
Register == /\ phase = "asked"
            /\ IF CheckRootCount /\ InvalidRootCount(root)
                  \* Arity is syntax, so its error stays on the plain request path.
                  THEN /\ phase' = "done"
                       /\ frame' = "error"
                       /\ envelope' = "json"
                  ELSE IF (QueryGateFirst /\ root = "encrypted")
                  \* The old semantic parser refuses _join before SSE can route it.
                  \/ (~SyntaxRoute /\ root = "join")
                  THEN /\ phase' = "done"
                       /\ frame' = "error"
                       /\ envelope' = "http"
                  ELSE /\ phase' = "registered"
                       /\ UNCHANGED <<frame, envelope>>
            /\ UNCHANGED <<root, ran, filter, eventRan>>
\* Validation refuses unsupported shapes before invoking the open check.
Validate == /\ phase = "registered"
            /\ IF Accepted(root)
                  THEN /\ phase' = "checked"
                       /\ UNCHANGED <<frame, envelope>>
                  ELSE /\ phase' = "done"
                       /\ frame' = "error"
                       /\ envelope' = IF StreamError THEN "graphql" ELSE "http"
            /\ UNCHANGED <<root, ran, filter, eventRan>>
\* A valid shape runs the ordinary open check before reporting readiness.
Open == /\ phase = "checked"
        /\ phase' = "open"
        /\ frame' = "ready"
        /\ ran' = TRUE
        \* Plain non-view collections bind their stable ID, including underscore names.
        /\ filter' = (root = "collection" \/ (root = "underscoreCollection" /\ BindUnderscore))
        /\ UNCHANGED <<root, envelope, eventRan>>
\* An update of another collection must not run a query for a bound collection.
OtherUpdate == /\ phase = "open"
               /\ phase' = "done"
               /\ eventRan' = ~filter
               /\ UNCHANGED <<root, frame, envelope, ran, filter>>
\* The model covers root checking; query authorization has its own open model.
Next == Register \/ Validate \/ Open \/ OtherUpdate
\* A completed step or no change at all forms an execution.
Spec == Init /\ [][Next]_vars
\* An unsupported root never invokes a query or reports an open stream.
INV_SupportedOnly == ~Supported(root) => ~ran /\ phase # "open"
\* A legal collection name is not refused just because it begins with '_'.
INV_LegalCollection == Supported(root) => frame # "error"
\* Root refusal uses the same GraphQL frame as other subscription errors.
INV_GraphqlError == frame = "error" /\ ~InvalidRootCount(root) => envelope = "graphql"
\* A root-count error never changes the plain JSON response into SSE.
INV_RootCountJson == InvalidRootCount(root) => envelope \in {"none", "json"}
\* Plain collection subscriptions never query an unrelated collection's update.
INV_OtherCollectionSkipped == root \in {"collection", "underscoreCollection"} => ~eventRan
=============================================================================
