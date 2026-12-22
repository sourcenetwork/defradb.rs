---------------------------- MODULE BrowserRootGate ----------------------------
\* Story: a browser node validates a document that may hold a mutation or a
\* subscription operation, selected or not. The native node builds its schema
\* with a Mutation root only when a collection exists. Both builds check
\* subscription roots before operation selection. The browser must never accept a document the
\* native node refuses for either reason.
\* Rust: crates/engine/query/src/runner/introspection_disabled/document.rs validate,
\* validate_selections; crates/engine/query/src/runner/introspection_disabled.rs needs_collections.
\* Rust: crates/engine/query/src/query_parse/parser.rs check_subscription_roots.
\* Each RED configuration removes one guard.
CONSTANTS GateMutation, GateSubscriptionTypename, LoadCollections
\* hasCollections: the node has a collection; mutation: the document holds a
\* mutation operation; subTypename: it selects __typename on Subscription;
\* result: the browser's answer.
VARIABLES hasCollections, mutation, subTypename, result
\* All inputs and the answer.
vars == <<hasCollections, mutation, subTypename, result>>
\* The collections the browser sees: none unless it loads them for a mutation.
Seen == hasCollections /\ (mutation => LoadCollections)
\* Native refuses a mutation without collections, and __typename on Subscription.
NativeRefuses == (mutation /\ ~hasCollections) \/ subTypename
\* Any combination of inputs may arrive; nothing is answered yet.
Init == /\ hasCollections \in BOOLEAN
        /\ mutation \in BOOLEAN
        /\ subTypename \in BOOLEAN
        /\ result = "pending"
\* The browser answers by applying whichever guards are in place.
Answer == /\ result = "pending"
          /\ result' = IF subTypename /\ GateSubscriptionTypename THEN "refused"
                        ELSE IF mutation /\ ~Seen /\ GateMutation THEN "refused"
                        ELSE "accepted"
          /\ UNCHANGED <<hasCollections, mutation, subTypename>>
\* The document is answered once.
Spec == Init /\ [][Answer]_vars
\* The browser refuses whatever native refuses.
INV_RefusesAsNative == (result # "pending" /\ NativeRefuses) => result = "refused"
\* The browser accepts whatever native accepts.
INV_AcceptsAsNative == (result # "pending" /\ ~NativeRefuses) => result = "accepted"
=============================================================================
