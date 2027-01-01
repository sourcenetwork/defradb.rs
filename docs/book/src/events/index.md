# Events

Clients consume change through subscriptions, and the ordering guarantee is the whole
design: **events are published in commit-receipt order** (`CommitReceipt.seq`), the
same order the engine made commits durable and visible. There is no separate sequencer
to drift.

## The bus

The event bus (`crates/foundation/events`) publishes named events: `Update` (a document create,
update or delete, with the block payload), `Merge` / `MergeComplete` (replicated
merges), peer and connection events, replicator completions, ACP height/cache events,
quarantine events, and unique-index conflicts. Subscribers subscribe by name;
GraphQL subscriptions are the client surface.

Events fire from **ordered post-commit callbacks**: the transaction registers an
ordered `on_commit` hook, the engine's receipt stream dispatches ordered callbacks in
`seq` order across threads ([`crates/engine/storage/src/backends/regolith/event_order.rs`](https://github.com/sourcenetwork/defradb.rs/blob/main/crates/engine/storage/src/backends/regolith/event_order.rs)), and
a discarded transaction publishes nothing. A commit's events follow its durability,
never precede it.

## The two subscription shapes

- **The event stream** (`Update` and friends): a revision stream for consumers that
  want every commit. Bounded channels; a shared dropped-counter; a non-zero
  `check_and_reset_dropped()` tells the client to resync rather than silently miss
  revisions.
- **Document change notifications**: coalescing, lossless *invalidation*: one pending
  flag per document (swapped in one RCU), not a queue of revisions. A slow consumer
  gets "documents X, Y changed" once, not a backlog it cannot drain; it then re-reads.
  Capacity overflow sets `resync_required`, again visibly.

This split is deliberate: a projection builder wants the revision stream; a cache
wants the invalidation signal. Forging a durable, gap-free stream of *arrivals* (as
opposed to revisions) is the [arrival journal](../documents/arrival-journal.md), which
clients consume by cursor rather than subscription.

## Delivery contract

What each surface promises a consumer, answering the same seven questions for each.
Every answer cites the test or model invariant that holds it; TBD marks a question
with no evidence yet. Order is stated per collection only: each journal is per
collection, and events carry no sequence number, so no surface offers a consumer a
total order it can check across collections. The models are
[`ChangeDelivery.tla`](https://github.com/sourcenetwork/defradb.rs/blob/main/proofs/tla/ChangeDelivery.tla)
(publisher, journal and subscriber) and
[`EventOrder.tla`](https://github.com/sourcenetwork/defradb.rs/blob/main/proofs/tla/EventOrder.tla)
(the receipt-ordered dispatch).

### The supported pattern

Subscribe first, to document change notifications or to a GraphQL subscription of
the collection with no `docID`, `docIDs` or `filter` argument (one with any of them wakes
only for the documents it names or matches, so an update to another can wait unannounced). Then,
once the subscription request has returned its stream (never concurrently with it),
read `_documentUpdates` from the saved cursor up to `head`, and save the cursor with
what the read produced. Read again on every wake-up and every loss signal (a set
`resync_required`, an ended stream), subscribing again first when the stream ended.
A read that fails with `update cursor is no longer available on this node: resync the
collection and read after cursor <oldest>` is the third loss signal: a truncate without
a filter dropped rows the reader had not read yet, so it resyncs the collection and
saves `<oldest>` as its cursor (`defra.events.delivery.unavailable`).
A subscriber that does this observes every committed update of the collection, local
or merged, that it is allowed to see, exactly once and in commit order, with no rescan
unless that third signal asks for one:
`ChangeDelivery.tla` `INV_ExactlyOnce`, `INV_CommitOrder` and `EventuallyObserved`
(GREEN `MC_ChangeDelivery_Green_Closing.cfg` and `MC_ChangeDelivery_Green_Coalescing.cfg`).
Exactly once covers the journal reads and the saved cursor, not what a consumer does with
a row: one that applies an update and stops before it saves the cursor reads that update
again, so its effect and the cursor save must commit together, or the effect must be
idempotent.
In a collection with a `@policy`, a row is not shown when its document is deleted or
purged, or when the reader may not read the document; the cursor moves past it
anyway, so a row hidden when the reader reads past it is skipped for good, even if
access is granted later (`defra.events.delivery.visibility`; `INV_HiddenNotShown`,
`Red_GateOff`, `Red_HiddenStalls`). An update observed before its document was
deleted stays observed. In a collection without a policy (other than a `@chunk` collection, whose rows follow their parent document's access) every row is shown, a
deleted document's included.
Reading before subscribing can miss an update for good (`Red_ReadBeforeSubscribe`).
The raw event subscription is not a wake-up source for this pattern: its loss counter
wakes nobody (`Red_CounterNoWake`).

### Event bus through the embedded API (`Node::subscribe`)

| Question | Answer | Evidence |
|---|---|---|
| Delivery | At most once. A full buffer drops the event and adds one to the subscription's dropped counter; the subscription stays open. | `crates/foundation/events/tests/unit/channel_bus.rs` `ordinary_raw_subscription_remains_open_after_overflow` |
| Duplicates | TBD: whether one update's `Update` event can go out twice (`is_retry`, a block merged again by a fresh handler). | none yet |
| Order within a collection | Commit-receipt order, for local writes and P2P merges alike: both register their events as ordered post-commit callbacks (`register_ordered_events`), which go out in receipt order. | `EventOrder.tla` `Ordered`, `INV_CommitOrder`; `crates/engine/storage/src/backends/regolith/event_order.rs` `a_later_receipt_waits_for_an_earlier_commit_still_in_flight`; `event_order.rs` `reversed_concurrent_receipts_dispatch_in_seq_order` |
| Order across collections | Not stated: events carry no sequence number. | none |
| Restart | Nothing survives: the bus is in memory and keeps no cursor. | `proofs/survey/events.md` (live-only) |
| Shutdown | `Node::shutdown` closes the bus: a subscription an embedder still holds ends, so its `recv` returns `None`. | `crates/entry-points/defra-node/src/shutdown_bus_tests.rs` `shutdown_ends_a_subscription_the_embedder_still_holds` |
| Resubscription | A new subscription sees only events published after it. Subscribe, then read state; reading first can miss an update. | `ChangeDelivery.tla` `Red_ReadBeforeSubscribe` |
| Gap detection | The dropped counter, read with `check_and_reset_dropped()`. It is raised for every drop, but it wakes no reader: a reader that drained the buffer and read zero just before the count landed waits with nothing to wake it. | `crates/foundation/events/tests/unit/channel_bus.rs` `raw_overflow_recorded_after_a_drain_is_counted_but_wakes_no_reader`; `ChangeDelivery.tla` `Red_CounterNoWake` |
| Combination | Not supported as the wake-up source of the pattern above. | `ChangeDelivery.tla` `Red_CounterNoWake` |

### GraphQL subscription over SSE

| Question | Answer | Evidence |
|---|---|---|
| Delivery | At most once, with the loss signalled: an overflow ends the stream before any result queued behind it. | `crates/surfaces/http/tests/integration/graphql_sse_recovery.rs` `overflow_ends_the_graphql_stream_before_a_queued_result`; `SseDelivery` `INV_DetectedLossEnds` |
| Duplicates | TBD, as for the event bus it is built on. | none yet |
| Order within a collection | Commit-receipt order, as the event bus. | `EventOrder.tla` `Ordered`, `INV_CommitOrder` |
| Order across collections | Not stated. | none |
| Restart | The stream ends with the process; nothing resumes it. | `proofs/survey/events.md` (live-only) |
| Resubscription | A new stream sees only what is published after it. Subscribe, then read the journal. | `ChangeDelivery.tla` `Red_ReadBeforeSubscribe` |
| Gap detection | The stream ends, and the end wakes a reader that already drained what it had. A loss recorded after the last message, just before the queue ended, is checked on the end too, so it ends the stream for a resync instead of reading as a plain complete. | `crates/foundation/events/tests/unit/channel_bus.rs` `overflow_wakes_reader_that_drained_before_loss_was_recorded`; `crates/database/db/tests/stream/delivery.rs` `a_loss_recorded_before_the_queue_ended_is_a_resync_not_a_plain_end`, `a_queue_that_ends_without_a_loss_completes_without_a_resync`; `SseDelivery` `LossEndsStream`, `DeliveryFrames` `INV_LossReported` |
| Combination | Supported: on every result and on the end of the stream (subscribing again first), read the update journal from the cursor. | `ChangeDelivery.tla` `MC_ChangeDelivery_Green_Closing.cfg` |

### Polling a GraphQL subscription through the C API

If the event queue loses an update, `defra_subscription_poll` returns a final
GraphQL result (status `0`) with `data: null` and `errors[0].extensions.code`
set to `RESYNC_REQUIRED`. Close that ID, subscribe again, then read the
current state. A subscription that ends normally reports the end (status `1`)
without a resync result.

### Skipping a client's own writes

A client that both writes and subscribes can tag its requests with an origin of its
own choosing: the `x-defradb-origin` header over HTTP (`HttpClient::with_origin` in
the CLI's client), `Node::with_origin` through the embedded API. The `Update` events a
tagged request's create, update or delete publishes carry that tag (`Update::origin`);
an event merged from a peer, or made by an untagged request, carries none. A GraphQL
subscription sent with the same header skips the events carrying its tag before it
runs the subscription's query, so it never spends a query on, or sends, a change its
own client made, even one whose response has not reached the client yet. The tag is
the client's, not its identity's: several client processes acting as one identity each
pick their own tag and still see each other's writes. It filters only the event
stream: the update journal still holds every row, so the supported pattern above
reads a client's own updates back. Go has no such header and ignores it.

| Question | Answer | Evidence |
|---|---|---|
| Which events are skipped | Exactly the events whose tag equals the subscription's; a subscription or event without a tag skips nothing. | `reqs/defra/change-delivery.md` `defra.events.origin.skip-own`; `tools/integration-test/tests/testo/subscription/with_origin.rs`; `SseDelivery` `origin_skips_only_own`; `SubscriptionOrigin.tla` `INV_NoQueryForOwn`, `INV_OthersDelivered` |

### Skipping another collection's updates

A GraphQL subscription whose root field is a plain collection selection reads one collection. When the stream
opens it resolves that collection's stable ID, once, and from then on skips, before building the query, an
update another collection published, so a node serving many idle streams pays no query for collections they do
not read. A relation or nested `_join` selection still reads its root collection alone. An open `_commits`
subscription keeps every update; query-only roots such as aggregates and journal fields are refused at open. A view keeps every
update too: its rows come from its source query, whose writes carry the source's collection ID. The update's
collection is read through `Update::observation_collection_id`; comparing `collection_id` would drop a chunk
rebuild or a merge of the subscribed collection, whose `collection_id` is a version ID. Filtering needs the
collection to resolve when the stream opens: a stream whose lookup fails then (traced as a warning) stays
unfiltered for its whole life, and keeps every update rather than going silent. Go filters the same way for a
plain `Select`, views included (`#4909`), and fails the subscription when the lookup fails.

| Question | Answer | Evidence |
|---|---|---|
| Which events are skipped | Exactly another collection's, once the stream resolved its collection at open, each counted and traced when it reaches the collection filter (the origin filter runs first); an update of the subscribed collection is never skipped for its collection, and a selection naming no collection, a view, or a stream whose collection did not resolve skips nothing. | `reqs/defra/change-delivery.md` `defra.events.collection.skip-other`, `.own`, `.root`, `.unfiltered`; `tools/integration-test/tests/testo/subscription/with_collection.rs`; `crates/database/db/tests/stream/delivery.rs`; `SubscriptionCollection.tla` `INV_NoQueryForOther`, `INV_SameSkipped`; `SseDelivery` `collection_skip_only_other`, `same_collection_queried`, `version_id_would_be_skipped` |

### Document change notifications (`subscribe_document_changes`, `subscribe_collection_changes`)

| Question | Answer | Evidence |
|---|---|---|
| Delivery | A lossless invalidation, not a revision stream: the changed documents' state is written first, then the reader is woken. Revisions of one document coalesce into one pending entry. | `crates/foundation/events/tests/integration/document_changes.rs` `history_revisions_coalesce_without_changing_raw_events`, `publishing_races_with_draining_without_losing_a_wake` |
| Duplicates | Each published update is counted in exactly one batch; a document is reported again only for a later update. | `crates/foundation/events/tests/integration/document_changes.rs` `publishing_races_with_draining_without_losing_a_wake` (10 000 published, 10 000 counted), `distinct_document_overflow_is_one_bounded_resync_then_recovers` |
| Order within a collection | Not a sequence: a wake-up names documents, not an order. | none |
| Order across collections | Not stated. | none |
| Restart | Nothing survives. | `proofs/survey/events.md` (live-only) |
| Resubscription | Subscribe, then read; a subscription filtered to collections is woken only by them. | `crates/foundation/events/tests/integration/document_changes.rs` `collection_scope_ignores_other_collections`; `ChangeDelivery.tla` `Red_ReadBeforeSubscribe` |
| Gap detection | Too many distinct pending documents clear the set and set `resync_required`, once, with a wake-up. | `crates/foundation/events/tests/integration/document_changes.rs` `distinct_document_overflow_is_one_bounded_resync_then_recovers` |
| Combination | Supported: the recommended wake-up source for the pattern above. P2P merges feed it through the same `Update` event as local writes (`Message::as_update`); a test through a merge is TBD. | `ChangeDelivery.tla` `MC_ChangeDelivery_Green_Coalescing.cfg`, `Red_WakeBeforeState` |

### Arrival journal (`_documentArrivals`)

| Question | Answer | Evidence |
|---|---|---|
| Delivery | Durable, read by cursor. One row per document, however it arrived. In a collection with a `@policy`, a reader is handed only the rows of documents it may read that are neither deleted nor purged, through the update journal's gate (`Gate::admits`); in a `@chunk` collection, only the rows of chunks whose parent it may read and whose parent's current text uses them. | `reqs/defra/change-delivery.md` `defra.events.arrivals.visibility`, `defra.events.arrivals.chunk`; `tools/integration-test/tests/testo/subscription/delivery/arrivals.rs`, `tools/integration-test/tests/testo/chunk/journal_visibility.rs`; `crates/database/db/tests/read/arrival_transactions.rs` `rollback_is_atomic_and_duplicate_arrivals_do_not_advance`; `CommitOrderedAppend.tla` (regolith) |
| Duplicates | A create racing a merge of the same document keeps one row. A full truncate lets the same DocID arrive again at a new cursor. | `crates/database/db/tests/read/arrival_transactions.rs` `rollback_is_atomic_and_duplicate_arrivals_do_not_advance`; `defra.events.arrivals.retention` |
| Order within a collection | Commit order, consecutive cursors from the oldest retained row. | `crates/database/db/tests/read/arrival_transactions.rs` `reversed_concurrent_commits_receive_cursors_in_commit_order` |
| Order across collections | None: each collection has its own cursors. | none |
| Restart | The journal and a saved cursor survive a reopen. Retention across backup restore and `drop_all`: TBD. | `crates/database/db/tests/read/arrival_transactions.rs` `cursor_survives_database_reopen` |
| Retention | A full truncate removes arrivals through the head it reads, including in the collection's chunk journals. A filtered truncate, a delete or a purge keeps them. | `defra.events.arrivals.retention`; `tools/integration-test/tests/testo/subscription/delivery/arrivals.rs` |
| Resubscription | A read with or without `docID` skips removed cursors before counting toward `limit`. If a full truncate left no rows, `next` is `head`. Visibility checks still apply to retained rows (see Gap detection). | `defra.events.arrivals.retention` |
| Gap detection | The stored rows are dense; in a read without `docID`, a row missing from storage in the read range is an error, never skipped. A `docID` read takes each cursor from the document's once key and does not read the row, so it does not detect a missing row. The cursors a reader is handed are not: a row of a document it may not read, or of a deleted or purged document in a collection with a `@policy`, is passed silently and `next` moves past it (`arrivals::read`, `execute_arrivals_query`). A cursor past `head` fails with `arrival cursor is beyond this node's collection head` (a test through a client is TBD). | `crates/database/db/src/event/arrivals.rs` |
| Combination | Read on wake-up. Arrivals announce documents, not removals. A full truncate sends no resync signal here: rebuild derived state from the collection after a truncate. | `defra.events.arrivals.retention` |

### Update journal (`_documentUpdates`)

| Question | Answer | Evidence |
|---|---|---|
| Delivery | Durable, read by cursor: one row per update that changed its document, local or merged. A create adds no row. In a collection with a `@policy`, a reader is handed only the rows of documents it may read that are neither deleted nor purged; in a `@chunk` collection, only the rows whose parent document it may read; the others are hidden from it. | `reqs/defra/change-delivery.md` `defra.events.delivery.merge-once`, `defra.events.delivery.visibility`, `defra.events.delivery.chunk`; `tools/integration-test/tests/testo/subscription/delivery/merge_once.rs`, `visibility.rs`, `tools/integration-test/tests/testo/chunk/journal_visibility.rs`; `DocumentUpdateJournal.tla` `INV_Once` |
| Duplicates | None: (collection, document short ID, block) is the once key, so a block merged a second time (by a handler that does not yet know it was applied) adds no row. A block the node already applied is skipped before the merge, from the durable head set (`DbMergeHandler::composite_was_applied`), so the once key is held by a database-level test only; no client-level test reaches a second merge. A truncate without a filter keeps the once keys of the rows it drops (only regolith writes them), and a document created again after it takes a new short ID, so its updates add rows again even when they repeat a dropped row's DocID and block. | `crates/database/db/tests/merge/update_journal.rs` `a_block_merged_again_by_another_handler_adds_no_second_row`; `ChangeDelivery.tla` `Red_ReMergeAppends`; `defra.events.delivery.retention`, `tools/integration-test/tests/testo/subscription/delivery/retention.rs` `a_document_recreated_after_a_full_truncate_adds_rows_again`; `UpdateJournalRetention.tla` `INV_EveryWriteHasRow`, `Red_DocId` |
| Order within a collection | Commit order, dense cursors from the oldest row still kept (1 until a truncate without a filter drops rows), for local writes and merges. | `defra.events.delivery.order`; `crates/database/db/tests/read/update_transactions.rs` `commit_order_rollback_and_replayed_updates` |
| Order across collections | None: each collection has its own cursors. | `ChangeDelivery.tla` (one collection; out of scope) |
| Restart | The journal and a saved cursor survive a reopen with no gap and no duplicate. A row stays until its collection is truncated without a filter; no age or row count drops one, and a filtered truncate, a delete or a purge drops none. A truncate without a filter drops every row up to the head it read, a slice of 1,024 at a time from the oldest kept row, so the dropped rows are always one run from cursor 1, and `head` keeps counting, so no cursor is handed out twice. The truncate runs as several transactions and reads that head after its document deletes commit, so the rows of a document created while it runs can be dropped though the document survives; a reader holding a cursor before them is told to resync. A truncate that fails or crashes after deleting the documents and before dropping the rows leaves those rows until the next truncate without a filter; the truncate itself reports the failure. Retention across backup restore and `drop_all`: TBD. | `defra.events.delivery.resume`, `defra.events.delivery.retention`; `crates/database/db/tests/read/update_transactions.rs` `updates_and_replay_checkpoint_survive_reopen`; `crates/database/db/tests/read/update_retention.rs`; `UpdateJournalRetention.tla` `INV_Prefix`, `Red_Anywhere`, `Red_Reset` |
| Resubscription | A read is a snapshot of rows up to `head`; a reader that saves its cursor with its effect resumes exactly. | `ChangeDelivery.tla` `Red_CursorNotDurable` |
| Gap detection | The stored rows are dense from the oldest kept row: a row missing from storage above it is an error, and a cursor past `head` fails with `update cursor is beyond this node's collection head` through every client. The cursors a reader is handed are not dense: a row hidden from it (see Delivery) is passed silently, `next` moves past it, and no error is raised. A cursor whose next row a truncate dropped fails with `update cursor is no longer available on this node: resync the collection and read after cursor <oldest>`, and reading after `<oldest>` returns every row kept; it is never answered with the rows that are left. | `defra.events.delivery.beyond-head`, `defra.events.delivery.visibility`, `defra.events.delivery.unavailable`; `UpdateJournalRetention.tla` `INV_NoSilentGap`, `Red_Skip`; `crates/database/db/tests/read/update_transactions.rs` `a_scan_is_closed_when_a_row_is_missing`; `crates/database/db/tests/read/update_visibility.rs` `a_deleted_private_documents_updates_are_shown_to_nobody` |
| Combination | The durable half of the pattern above, for the rows the reader is allowed to see. | `ChangeDelivery.tla` `INV_ExactlyOnce`, `INV_CommitOrder`, `INV_HiddenNotShown`, `EventuallyObserved` |

### What counts as breaking

Weakening any answer above is a breaking change: a surface's delivery class (at most
once with a signal, lossless invalidation, durable), its order, its loss signal, or how
long a journal cursor stays valid. Such a change says so in its PR and updates this
section, the `defra.events.delivery` requirements and the models in the same change.

## P2P forwarding

Committed writes are handed to the replication broadcaster (push-to-replicators plus
gossip): the broadcast marker is written durably, and only then does the committing
transaction report success, so "committed" always implies "at least queued for
replication" (see [Push and pull](../p2p/sync.md)).

> **Why receipt order and not wall-clock or per-source order.** Two workers commit at
> the same microsecond on different cores: a timestamp cannot order them, and each
> source ordering them "itself first" is not an order at all. The commit receipt is
> the one sequence the engine already totally ordered, and ordering events by it makes
> the event stream a faithful log of what became visible, when, without a second
> coordinator to keep honest.
