------------------------- MODULE SubscriptionOrigin -------------------------
\* The story. Two client processes, A and B, act as one identity. Each has a
\* GraphQL subscription open, sent with its own origin tag ("a" and "b"). A
\* sends a create with its tag. The create commits, and the commit publishes
\* one update event to both subscriptions. The create's response travels back
\* to A on its own: it can reach A before or after A's subscription takes the
\* event, so A cannot tell its own write by the document ID the response
\* carries. Each subscription, for each event, either skips it or runs the
\* subscription's scoped query and sends the result.
\*
\* Who acts: the commit that publishes the event, the response to A, and the
\* two subscription loops.
\* What must never happen: A's subscription runs a query for A's own write;
\* B's subscription misses A's write because B shares A's identity.
\*
\* This models the tag stamped when the write registers its event
\* (`register_update_event_callback` in
\* `crates/database/db/src/event/emission.rs`, and the autocommit producers in
\* `crates/database/db/src/write/autocommit/{create,update,delete}.rs`, which
\* read `RequestContext::origin`), the header read into the context
\* (`origin_from_headers` in `crates/surfaces/http/src/auth_middleware.rs`),
\* and the skip in `graphql` in
\* `crates/database/db/src/stream/delivery/graphql.rs`, which `graphql_sse` in
\* `crates/surfaces/http/src/handlers/graphql/query.rs` runs with the
\* subscriber's tag in its context
\* (`subscription_accepts_origin` in `crates/engine/query/src/subscription.rs`).
EXTENDS Naturals

\* Bug names the guard a red run removes: "none", "by_identity" (skip by the
\* requester's identity instead of its tag), "by_doc_id" (the client skips the
\* documents its responses named, with no tag) or "untagged" (the producer
\* does not stamp the request's tag on the event).
CONSTANT Bug

\* The two subscribing clients.
Clients == {"A", "B"}
\* The tag each client sends with its requests and its subscription.
Tag == [c \in Clients |-> IF c = "A" THEN "a" ELSE "b"]

\* committed is TRUE once A's create has committed and published its event.
\* eventTag is the tag the event carries: "a", or "none" when untagged.
\* responded is TRUE once the create's response, with its document ID, has
\* reached A.
\* pending[c] is TRUE while client c's subscription holds the event, not yet
\* handled.
\* queried[c] is TRUE once client c's subscription ran its query for the event.
\* delivered[c] is TRUE once client c's subscription sent the event's result.
VARIABLES committed, eventTag, responded, pending, queried, delivered
\* Every variable, for unchanged clauses.
vars == <<committed, eventTag, responded, pending, queried, delivered>>

\* Nothing has happened yet: no commit, no event, no response.
Init ==
  \* The create has not committed.
  /\ committed = FALSE
  \* No event exists yet, so it carries no tag.
  /\ eventTag = "none"
  \* A has no response yet.
  /\ responded = FALSE
  \* Neither subscription holds an event.
  /\ pending = [c \in Clients |-> FALSE]
  \* Neither subscription ran a query.
  /\ queried = [c \in Clients |-> FALSE]
  \* Neither subscription sent a result.
  /\ delivered = [c \in Clients |-> FALSE]

\* A's create commits. Its event, stamped with A's tag when the write
\* registered it, goes to both subscriptions. The red "untagged" run publishes
\* the event with no tag.
Commit ==
  \* The create commits once.
  /\ ~committed
  /\ committed' = TRUE
  \* The event carries A's tag, unless the producer forgets it.
  /\ eventTag' = IF Bug = "untagged" THEN "none" ELSE Tag["A"]
  \* Both subscriptions now hold the event.
  /\ pending' = [c \in Clients |-> TRUE]
  \* The response and the loops have not moved.
  /\ UNCHANGED <<responded, queried, delivered>>

\* The create's response reaches A, at any time after the commit.
Respond ==
  \* Only a committed create has a response.
  /\ committed /\ ~responded
  /\ responded' = TRUE
  \* Nothing else moves.
  /\ UNCHANGED <<committed, eventTag, pending, queried, delivered>>

\* Whether client c's subscription skips the event. The fix compares the
\* event's tag with the subscription's. The red "by_identity" run compares
\* identities, which A and B share, so both skip. The red "by_doc_id" run has
\* A skip only the document its response already named, so an event that
\* arrives first is not skipped.
Skips(c) ==
  CASE Bug = "by_identity" -> TRUE
    [] Bug = "by_doc_id" -> c = "A" /\ responded
    [] OTHER -> eventTag = Tag[c]

\* Client c's subscription takes the event: it skips it, or runs the scoped
\* query and sends the result.
Handle(c) ==
  \* The subscription holds the event.
  /\ pending[c]
  \* It takes it.
  /\ pending' = [pending EXCEPT ![c] = FALSE]
  \* A skipped event runs no query and sends nothing; any other does both.
  /\ IF Skips(c)
     THEN UNCHANGED <<queried, delivered>>
     ELSE /\ queried' = [queried EXCEPT ![c] = TRUE]
          /\ delivered' = [delivered EXCEPT ![c] = TRUE]
  \* The commit and the response do not move.
  /\ UNCHANGED <<committed, eventTag, responded>>

\* One step: the commit, the response, or a subscription loop.
Next == Commit \/ Respond \/ \E c \in Clients : Handle(c)

\* A's subscription never spends a query on A's own write, whenever the
\* response arrives.
INV_NoQueryForOwn == ~queried["A"]

\* B, which shares A's identity, receives A's write once it has handled the
\* event.
INV_OthersDelivered == (committed /\ ~pending["B"]) => delivered["B"]

\* The whole behaviour: start, then take steps.
Spec == Init /\ [][Next]_vars
=============================================================================
