------------------------ MODULE SubscriptionRootOpen ------------------------
EXTENDS Naturals, Sequences
\* A client asks to open a subscription. Its text is routed and its root is
\* checked first. Then the server decides the caller's access, which asks for
\* the whole node's permission when the root names no single collection, and
\* only then registers the subscription on the event bus and runs the open
\* query. So a request its text refuses is answered as a GraphQL error: it is
\* never mistaken for an access denial (an HTTP 401) and never leaves a
\* subscriber behind. Every way the stream ends, a refusal by the open query, a
\* client that goes away included, drops the subscription and so releases it. Collections, including underscore-prefixed names, and
\* _commits may open. Query-only roots must send a GraphQL error through the stream,
\* not an HTTP error envelope, and complete without running a query. An
\* underscore name that might be a collection runs the open query once, which
\* is the schema lookup that refuses it if absent. A request
\* without exactly one expanded root keeps its plain JSON parse-error response.
\* Rust: crates/engine/query/src/subscription.rs root_shape;
\* crates/engine/query/src/subscription/operation_kind.rs selected_operation_is_subscription_with_limits;
\* crates/engine/query/src/query_parse/validation.rs validate_select_collection;
\* crates/database/db/src/stream/delivery/graphql.rs refused_open, graphql;
\* crates/foundation/events/src/subscription.rs Registration;
\* crates/surfaces/http/src/handlers/graphql/query.rs graphql_transactional, graphql_sse.
\* Each constant removes one of the checks for a RED counterexample.
\* Order is the order of the three steps before the open query: "validate" the
\* root's text, "access" decide the caller's permission, "subscribe" register on
\* the bus. ReleaseOnDrop takes the subscription off the bus when its stream
\* ends.
CONSTANTS Order, ReleaseOnDrop,
          CheckShape, AllowUnderscore, RejectEncrypted, StreamError, QueryGateFirst,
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
                  \* An unreserved underscore name is a collection shape; the open
                  \* query, not the shape check, finds out the schema lacks it.
                  ELSE IF root = "unknownUnderscore" THEN TRUE
                  ELSE Supported(root)
\* The response and whether the query executor was called are recorded.
\* subscribed: the subscription is on the bus now; wasSubscribed: it ever was.
\* stage: how many of the three steps before the open query have run.
VARIABLES root, phase, frame, envelope, ran, filter, eventRan, subscribed, wasSubscribed, stage
\* All changing state, for stuttering and unchanged clauses.
vars == <<root, phase, frame, envelope, ran, filter, eventRan, subscribed, wasSubscribed, stage>>
\* Roots whose text alone refuses them: neither a collection shape nor an
\* underscore name the open query decides.
ShapeRefused(r) == ~Supported(r) /\ r # "unknownUnderscore"
\* The orders a configuration can run the three steps in. The real server runs
\* GreenOrder; each other one is a planted bug.
GreenOrder == <<"validate", "access", "subscribe">>
SubscribeFirstOrder == <<"subscribe", "validate", "access">>
AccessFirstOrder == <<"access", "validate", "subscribe">>
\* The step the server is about to run, once `stage` steps have run.
NextStep == Order[stage + 1]
\* A root names no single collection when it is not a plain collection, so
\* deciding its access asks for the whole node's permission. The caller here
\* holds collection permissions and no node permission, the case that matters.
NodeScoped(r) == r \notin {"collection", "underscoreCollection"}
\* Every root class starts as a new subscription request.
Init == /\ root \in Roots
        /\ phase = "asked"
        /\ frame = "none"
        /\ envelope = "none"
        /\ ran = FALSE
        \* No collection is bound and no unrelated update has run yet.
        /\ filter = FALSE
        /\ eventRan = FALSE
        /\ subscribed = FALSE
        /\ wasSubscribed = FALSE
        /\ stage = 0
\* A query-only encrypted-field gate must not preempt SSE root validation.
Route == /\ phase = "asked"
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
               ELSE /\ phase' = "routed"
                    /\ UNCHANGED <<frame, envelope>>
         /\ UNCHANGED <<root, ran, filter, eventRan, subscribed, wasSubscribed, stage>>
\* Validation refuses unsupported shapes before invoking the open check. A
\* refused stream ends, so the subscription it holds, if any, is dropped.
Validate == /\ phase = "routed"
            /\ stage < 3
            /\ NextStep = "validate"
            /\ IF Accepted(root)
                  THEN /\ stage' = stage + 1
                       /\ UNCHANGED <<phase, frame, envelope, subscribed>>
                  ELSE /\ phase' = "done"
                       /\ frame' = "error"
                       /\ envelope' = IF StreamError THEN "graphql" ELSE "http"
                       /\ subscribed' = IF ReleaseOnDrop THEN FALSE ELSE subscribed
                       /\ UNCHANGED stage
            /\ UNCHANGED <<root, ran, filter, eventRan, wasSubscribed>>
\* The access decision passes: the caller holds what the root needs.
AccessPasses == /\ phase = "routed"
                /\ stage < 3
                /\ NextStep = "access"
                /\ stage' = stage + 1
                /\ UNCHANGED <<root, phase, frame, envelope, ran, filter, eventRan,
                               subscribed, wasSubscribed>>
\* The access decision denies a root that needs the node's permission, which a
\* caller holding only collection permissions lacks: an HTTP 401 envelope, not a
\* GraphQL error. A denied request ends, so the subscription it holds, if any,
\* is dropped.
AccessDenies == /\ phase = "routed"
                /\ stage < 3
                /\ NextStep = "access"
                /\ NodeScoped(root)
                /\ phase' = "done"
                /\ frame' = "denied"
                /\ envelope' = "http"
                /\ subscribed' = IF ReleaseOnDrop THEN FALSE ELSE subscribed
                /\ UNCHANGED <<root, ran, filter, eventRan, wasSubscribed, stage>>
Access == AccessPasses \/ AccessDenies
\* The server registers the subscription on the event bus, so no update
\* committed from now on is lost.
Subscribe == /\ phase = "routed"
             /\ stage < 3
             /\ NextStep = "subscribe"
             /\ stage' = stage + 1
             /\ subscribed' = TRUE
             /\ wasSubscribed' = TRUE
             /\ UNCHANGED <<root, phase, frame, envelope, ran, filter, eventRan>>
\* The client goes away after the server registered it and before the open query
\* finished: its stream is dropped, which releases the subscription.
Disconnect == /\ phase = "routed"
              /\ subscribed
              /\ phase' = "done"
              /\ subscribed' = IF ReleaseOnDrop THEN FALSE ELSE subscribed
              /\ UNCHANGED <<root, frame, envelope, ran, filter, eventRan, wasSubscribed, stage>>
\* A valid shape runs the ordinary open query before reporting readiness. That
\* query is the schema lookup: it refuses a name the schema does not hold.
Open == /\ phase = "routed"
        /\ stage = 3
        /\ ran' = TRUE
        /\ IF root = "unknownUnderscore" /\ CheckCollection
              THEN /\ phase' = "done"
                   /\ frame' = "error"
                   /\ envelope' = "graphql"
                   /\ filter' = FALSE
                   \* The refused stream is dropped and its subscription with it.
                   /\ subscribed' = IF ReleaseOnDrop THEN FALSE ELSE subscribed
              ELSE /\ phase' = "open"
                   /\ frame' = "ready"
                   \* Plain non-view collections bind their stable ID, including underscore names.
                   /\ filter' = (root = "collection"
                                 \/ (root = "underscoreCollection" /\ BindUnderscore))
                   /\ UNCHANGED <<envelope, subscribed>>
        /\ UNCHANGED <<root, eventRan, wasSubscribed, stage>>
\* An update of another collection must not run a query for a bound collection.
OtherUpdate == /\ phase = "open"
               /\ phase' = "done"
               /\ eventRan' = ~filter
               \* The stream ends here, as a client going away does: its handle
               \* is dropped, which releases the subscription.
               /\ subscribed' = IF ReleaseOnDrop THEN FALSE ELSE subscribed
               /\ UNCHANGED <<root, frame, envelope, ran, filter, wasSubscribed, stage>>
\* The model covers root checking and the order of the steps; query authorization has its own open model.
Next == Route \/ Validate \/ Access \/ Subscribe \/ Disconnect \/ Open \/ OtherUpdate
\* A completed step or no change at all forms an execution.
Spec == Init /\ [][Next]_vars
\* An unsupported root never reports an open stream, and only an unreserved
\* underscore name reaches the executor (its lookup is how the schema refuses it).
INV_SupportedOnly == ~Supported(root) => phase # "open" /\ (ran => root = "unknownUnderscore")
\* A legal collection name is not refused just because it begins with '_'.
INV_LegalCollection == Supported(root) => frame # "error"
\* Root refusal uses the same GraphQL frame as other subscription errors.
INV_GraphqlError == frame = "error" /\ ~InvalidRootCount(root) => envelope = "graphql"
\* A root-count error never changes the plain JSON response into SSE.
INV_RootCountJson == InvalidRootCount(root) => envelope \in {"none", "json"}
\* Plain collection subscriptions never query an unrelated collection's update.
INV_OtherCollectionSkipped == root \in {"collection", "underscoreCollection"} => ~eventRan
\* PROMISE: a request its text refuses never reaches the event bus, so it leaves
\* no subscriber behind.
INV_RefusedBeforeSubscribe == (frame = "error" /\ ShapeRefused(root)) => ~wasSubscribed
\* PROMISE: a request its text refuses is never answered as an access denial, whose
\* HTTP 401 would hide the GraphQL error the client needs.
INV_NeverDeniedByShape == ShapeRefused(root) => frame # "denied"
\* PROMISE: an ended stream, refused or not, holds no subscription.
INV_NoLeak == phase = "done" => ~subscribed
=============================================================================
