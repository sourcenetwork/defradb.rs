---------------- MODULE KmsSubscriptionRetry ----------------
\* Three topic joins can succeed independently. Shutdown must stop retries
\* even when the database still holds the transport. Successful joins stay joined.
\* Rust: crates/database/p2p/src/kms/pubsub_transport.rs start_subscription_retry,
\* retry_subscriptions; crates/foundation/edge/src/handle.rs spawn_service.
EXTENDS FiniteSets
\* Each switch removes one guard to demonstrate why it is needed.
CONSTANTS CancelOnStop, SkipConfirmed
\* joined remembers successes; stopped means service cancellation was observed.
\* bad records an attempt after cancellation or a repeated confirmed join.
VARIABLES joined, stopped, bad
\* The complete state of this small protocol.
vars == <<joined, stopped, bad>>
\* No topic is initially joined and shutdown has not begun.
Init == joined = {} /\ stopped = FALSE /\ bad = FALSE
\* A failed attempt changes nothing; a successful attempt remembers its topic.
Join == /\ (~stopped \/ ~CancelOnStop)
        /\ \E topic \in {1, 2, 3}:
             /\ (topic \notin joined \/ ~SkipConfirmed)
             /\ joined' = joined \cup {topic}
             /\ bad' = (bad \/ stopped \/ topic \in joined)
        /\ UNCHANGED stopped
\* The edge service observes closure and cancels while any subset has joined.
Stop == /\ ~stopped /\ stopped' = TRUE /\ UNCHANGED <<joined, bad>>
\* Attempts and shutdown interleave; idle states are allowed.
Next == Join \/ Stop
\* Stuttering includes failed attempts and waiting for a hub.
Spec == Init /\ [][Next]_vars
\* No attempt happens after shutdown or repeats a confirmed join.
INV_RetryGuards == ~bad
=============================================================
