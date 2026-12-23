----------------------- MODULE SubscriptionCollection -----------------------
\* The story. A client opens a GraphQL subscription whose root field is a
\* plain collection selection, and that selection reads collection S. Other
\* collections' documents change on the same node too. Every update the node
\* publishes reaches the subscription's loop. Before #3939 the loop ran the
\* subscription's scoped query (planner, storage reads, ACP) for every one,
\* and the query returned no rows when the update was another collection's.
\*
\* Fixed: when the stream opens it resolves its root collection's stable
\* collection ID, once, and from then on skips, before any query, an update
\* whose collection is not that ID. Go filters the same way for a plain
\* `Select` (`internal/db/subscriptions.go`, #4909).
\*
\* The update's collection is read through `Update::observation_collection_id`,
\* the stable ID, never through `collection_id`: a chunk rebuild and a merge
\* put the collection version ID in `collection_id` and the stable ID only in
\* the observation field. A skip that compared `collection_id` would drop a
\* chunk rebuild or a merged update of the subscribed collection.
\*
\* What must never happen: a query for another collection's update (the cost
\* this issue removes); a skipped update of the subscribed collection (a
\* subscription that silently stops delivering).
\* What must happen: every committed update is handled (queried or skipped),
\* and every update of the subscribed collection does run the query.
\*
\* Out of scope: which selections name a collection at all (`_commits`, root
\* aggregates, the journal's own fields and views do not; they pass no
\* filter, which the `no_filter` red run fixes), the scoped query's own answer
\* (`SseDelivery.tla`), and the update journal (`ChangeDelivery.tla`).
\*
\* Rust owners: crates/engine/query/src/subscription.rs
\* `subscription_accepts_collection`, `subscription_collection_name`,
\* `subscription_collection_filter`, and
\* crates/database/db/src/stream/delivery/graphql.rs `graphql`, which
\* crates/surfaces/http/src/handlers/graphql/query.rs `graphql_sse` feeds,
\* crates/entry-points/ffi/src/query/exec.rs `subscribe`,
\* crates/foundation/events/src/event.rs `Update::observation_collection_id`.
EXTENDS Naturals, FiniteSets, Sequences

\* The updates the node publishes.
CONSTANTS Updates
\* The updates of the collection the subscription reads.
CONSTANTS SameCollection
\* The updates whose `collection_id` field holds a version ID instead of the
\* stable collection ID: a chunk rebuild and a merge.
CONSTANTS VersionOnly
\* "safe" is the design; every other mode breaks exactly one guard.
CONSTANTS Mode

\* These updates belong to the subscribed collection.
ASSUME SameCollection \subseteq Updates
\* These updates hold a version ID in `collection_id`.
ASSUME VersionOnly \subseteq Updates
\* The subscribed collection is one collection of several.
ASSUME SameCollection # {}
\* The node publishes another collection's updates too.
ASSUME SameCollection # Updates
\* "by_version_id" compares `collection_id`; "skip_all" skips every update;
\* "no_filter" skips none.
ASSUME Mode \in {"safe", "by_version_id", "skip_all", "no_filter"}

\* Whether u is the subscribed collection's.
Same(u) == u \in SameCollection

\* Whether u holds a version ID in `collection_id`.
Versioned(u) == u \in VersionOnly

\* The ID the loop compares for u. The design reads the stable ID
\* (`observation_collection_id`), which is the subscribed collection's for
\* every u in SameCollection. The red reads `collection_id`, so a versioned u
\* answers with a version ID that never equals the subscription's stable ID.
EventCollectionId(u) ==
  IF Mode = "by_version_id" /\ Versioned(u) THEN "version" \o "Other"
  ELSE IF Same(u) THEN "S" ELSE "other"

\* The subscription's own stable collection ID.
SubscribedId == "S"

\* Whether the loop skips u before its query.
Skips(u) ==
  CASE Mode = "skip_all" -> TRUE
    [] Mode = "no_filter" -> FALSE
    [] OTHER -> EventCollectionId(u) # SubscribedId

\* Updates not yet taken by the loop; the ones whose query ran; the ones
\* skipped.
VARIABLES pending, queried, skipped
vars == <<pending, queried, skipped>>

Init == /\ pending = Updates
        /\ queried = {}
        /\ skipped = {}

\* One update reaches the loop: it is skipped, or its query runs.
Handle(u) ==
  /\ u \in pending
  /\ pending' = pending \ {u}
  /\ IF Skips(u)
     THEN /\ skipped' = skipped \cup {u}
          /\ queried' = queried
     ELSE /\ queried' = queried \cup {u}
          /\ skipped' = skipped

Next == \E u \in Updates : Handle(u)

\* The loop takes every pending update.
Fairness == WF_vars(\E u \in Updates : Handle(u))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Every variable stays in its range.
TypeOK == /\ pending \subseteq Updates
          /\ queried \subseteq Updates
          /\ skipped \subseteq Updates

\* No other collection's update ever runs a query: the cost this issue
\* removes. `skip_all` satisfies this too, so INV_SameSkipped is checked
\* beside it.
INV_NoQueryForOther == queried \cap (Updates \ SameCollection) = {}

\* The skip never drops an update of the subscribed collection, versioned ones
\* included: a safety claim that holds in every state.
INV_SameSkipped == SameCollection \cap skipped = {}

\* No update is both queried and skipped.
INV_NoDoubleHandling == queried \cap skipped = {}

\* Every update of the subscribed collection is queried in the end.
EventuallySameQueried ==
    \A u \in SameCollection : <>(u \in queried)

=============================================================================
