# `defra.events`: Change events and journals

- **Parents:** ["defra"]

A node tells its clients what changed through event subscriptions and through journals read by cursor. The delivery contract each one keeps is in `docs/book/src/events/index.md`.

# `defra.events.subscription.loss`: A subscription whose queue lost an update asks for a resync

- **Parents:** ["defra.events"]
- **Scenarios:** ["db::stream::delivery::a_lost_update_requires_a_resync_then_completes", "db::stream::delivery::a_loss_recorded_before_the_queue_ended_is_a_resync_not_a_plain_end", "db::stream::delivery::a_queue_that_ends_without_a_loss_completes_without_a_resync", "ffi::query::exec::tests::polling_a_gap_reports_resync_before_the_subscription_ends", "ffi::query::exec::tests::polling_a_clean_end_reports_no_gap"]
- **Scope:** "crate test, not testo: a testo client cannot shrink a node's event buffer, so it cannot make the bus drop an update; the core stream, HTTP SSE route and FFI service are driven directly with a one-slot buffer"

A subscription's bounded queue drops an update it cannot hold and counts the loss. The stream checks that counter before each update and once more when its queue ends: a loss recorded after the last message, just before the queue closed, still ends the stream with a resync notice rather than a plain complete, so the client reopens and reads the current state instead of trusting stale results. A queue that ends with no loss to report simply completes. The client sees this through the core's `DeliveryFrame::ResyncRequired`; over SSE the adapter ends the stream there and the client reopens it.

When a GraphQL subscription loses updates, a subscriber polling through the C API receives one final result with error code `RESYNC_REQUIRED` and message `subscription lost updates; resync required`. The subscription then ends. A normal end has no such result.

# `defra.events.subscription.receiver-loss`: Taking the receiver preserves the subscription's loss count

- **Parents:** ["defra.events"]
- **Scenarios:** ["channel_bus::tests::receiver_counts_overflow_and_keeps_delivering_after_reset", "channel_bus::tests::receiver_counts_losses_before_and_after_conversion", "channel_bus::tests::receiver_reports_loss_after_draining_a_queue_closed_by_overflow"]
- **Scope:** "crate test, not testo: a testo client cannot set a one-slot event buffer or inspect the loss count on the raw receiver returned by Subscription::into_receiver"

`Subscription::into_receiver` keeps the count of messages dropped on overflow, including losses before conversion. On the receiver, `dropped_count()` reads the count without clearing it and `check_and_reset_dropped()` returns it and resets it to zero. An ordinary receiver keeps the queued message and accepts another once the reader frees its slot. A receiver set to close on overflow still delivers the queued message, then reports disconnection. Draining either queue does not clear or increase the loss count.

# `defra.events.subscription.shutdown`: Shutting the node down ends the subscriptions an embedder holds

- **Parents:** ["defra.events"]
- **Scenarios:** ["shutdown_bus_tests::shutdown_ends_a_subscription_the_embedder_still_holds"]
- **Scope:** "crate test, not testo: a testo client can open a Node::subscribe subscription but cannot hold one across Node::shutdown"

A subscription from `Node::subscribe` ends when `Node::shutdown` returns: the teardown closes the event bus after the node's requests and network work have drained and before the store closes, so the subscription's `recv` returns `None` instead of waiting for an update that cannot come.

# `defra.events.subscription.roots`: A subscription opens only for a collection or `_commits`

- **Parents:** ["defra.events"]
- **Scenarios:** ["subscription::unsupported_shapes::top_level_aggregate_subscription_is_refused_on_open", "subscription::unsupported_shapes::document_updates_subscription_is_refused_on_open", "subscription::unsupported_shapes::cursor_subscription_is_refused_on_open", "subscription::unsupported_shapes::encrypted_query_subscription_is_refused_on_open", "subscription::unsupported_shapes::unknown_underscore_subscription_is_refused_on_open", "subscription::unsupported_shapes::join_root_subscription_is_refused_on_open", "subscription::unsupported_shapes::underscore_collection_subscription_delivers_updates", "subscription::unsupported_shapes::similarity_subscription_is_refused_on_open", "subscription::root_transport::multiple_root_subscriptions_keep_plain_json_transport", "subscription::root_transport::inline_depth_and_missing_roots_keep_sse_error_responses", "subscription::root_transport::nested_fragment_budget_errors_stay_on_sse", "subscription::root_transport::root_fragment_cycle_and_budget_errors_keep_plain_json_transport", "subscription::root_transport::repeated_root_fragments_keep_plain_json_transport", "subscription::unsupported_without_sse::aggregate_subscription_is_refused_without_sse", "subscription::unsupported_without_sse::cursor_subscription_is_refused_without_sse", "subscription::unsupported_without_sse::document_updates_subscription_is_refused_without_sse", "subscription::unsupported_without_sse::join_subscription_is_refused_without_sse", "subscription::unsupported_without_sse::similarity_subscription_is_refused_without_sse", "subscription::unsupported_without_sse::encrypted_subscription_is_refused_without_sse", "subscription_root_routing::semantic_root_errors_keep_the_selected_subscription_on_sse", "subscription::unsupported_without_sse::an_unsupported_field_among_several_roots_is_refused_without_sse", "subscription::unsupported_without_sse::an_unsupported_root_is_refused_before_the_operation_is_selected", "subscription::unsupported_without_sse::every_subscription_of_a_document_is_refused_before_one_is_selected", "subscription::unsupported_without_sse::an_embedded_only_view_interface_is_no_subscription_root", "http::subscription_open_release::an_open_the_query_refuses_leaves_no_subscriber_on_the_bus", "http::subscription_open_release::a_stream_dropped_by_its_client_leaves_the_bus", "http::subscription_open_release::an_unsupported_root_is_refused_before_access_is_decided", "http::subscription_open_release::a_text_the_parser_refuses_is_answered_before_access_is_decided", "subscription::root_transport::several_roots_with_an_unsupported_field_report_its_error_on_plain_json"]

A GraphQL subscription opens only when its single root field is a collection selection or `_commits`. Legal collection names beginning with `_` remain supported. A top-level aggregate (`COUNT`, `SUM`, `AVG`, `MIN` or `MAX`), encrypted query root, `SIMILARITY`, `_cursor`, `_documentUpdates`, or another query-only system root is refused at open with `Cannot query field "<field>" on type "Subscription".`. The refusal precedes query execution and update delivery. For a single-root subscription requested over SSE it is a GraphQL error in a `next` event followed by completion, not an HTTP error envelope. A selection expanding to multiple root fields, directly or through named or inline fragments, retains the plain HTTP `200` JSON error response: `parse error: subscription must have exactly one root field`. Operation-name selection and the node's fragment nesting limit for root expansion apply before choosing the transport. Go's subscription type likewise exposes collection fields and `_commits`, not these other roots; `_documentUpdates` is Rust-only and takes the same refusal.

The subscription root nesting budget counts named fragment spreads, not inline fragments. A fragment cycle anywhere in the document or excess named spread depth while expanding the root keeps the response on the plain path. An acyclic over-budget chain below the root still routes to SSE; the open query reports the normal fragment-nesting parse error in a `next` event. A single root nested only in inline fragments still selects SSE when requested; an unsupported root there reports its normal GraphQL error in the stream. A missing subscription collection, including `_nope`, uses the same bare undefined-field message as an unsupported root: `Cannot query field "_nope" on type "Subscription".`.

Repeated spreads of the same named fragment at the subscription root walk that fragment's AST once but count its root fields again for every spread, as the query parser's expansion does: `subscription { ...F ...F }` whose fragment `F` holds one collection root has two roots, so it keeps the plain HTTP `200` JSON error `parse error: subscription must have exactly one root field`. This does not merge distinct field AST nodes sharing a response key. Routing work and retained root references are bounded by the root AST and fragment graph, not its expanded paths. A shared fragment reached first by a shallow path must still reject a later over-budget root path, with the existing fragment-nesting error, and a depth error found while walking precedes the root-count error. Fields below the root do not contribute to this routing depth check. A zero root-fragment budget permits direct fields and inline wrappers but no named spread.

A subscription sent without `Accept: text/event-stream`, through any client or `Node::execute`, whose single root is unsupported answers the same `Cannot query field "<field>" on type "Subscription".` GraphQL error as at open, ahead of the `invalid subscription transport` refusal. That holds for a top-level aggregate, `_cursor`, `_documentUpdates`, `_join`, `SIMILARITY` and `encrypted_<Collection>`, as in Go. The refusal is checked on every subscription operation in the document before an operation is selected, and a document with several root fields where one is unsupported answers that field's error rather than the root count, as Go does: `subscription { _join { label } Other { label } }` answers `Cannot query field "_join" on type "Subscription".`, while several supported roots keep `parse error: subscription must have exactly one root field`. The check runs ahead of the introspection and export shortcuts, so a document holding an introspection query and an unsupported subscription is refused. An embedded-only collection, an interface type of a view's SDL, is on no root type and is refused like an unknown field: `Cannot query field "BookView" on type "Subscription".`. A subscription over SSE whose text is refused, by the root check or by the query parser (a fragment chain nested past the node's limit), is answered before access is decided and before the stream subscribes to the event bus, so an unsupported root is not turned into an authorization error and no subscriber is registered. A subscription dropped from the bus when its stream ends, whether the open query refuses it (a missing collection, a filter naming an unknown field), the client goes away or the stream completes, leaves no subscriber behind. The request stays on the plain path when any subscription of the document, selected or not, has other than one root field.

# `defra.events.delivery`: The update journal's delivery guarantees

- **Parents:** ["defra.events"]

`_documentUpdates(collection, after, limit)` pages the committed updates of one collection: `head` is the number of rows, `next` the cursor to read after, and each entry names a `cursor`, a `docID` and the `cid` of the update block. A create adds no row; each update that changed its document adds one. Rust-only: Go has no `_documentUpdates`, so none of these requirements has a Go test.

# `defra.events.delivery.resume`: A saved cursor resumes after the node reopens

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["subscription::delivery::resume::a_saved_cursor_resumes_after_a_reopen_in_commit_order"]

A client reads `_documentUpdates(collection: "User", after: "0")`, keeps `next`, and the node closes and reopens on the same data directory. Reading `after` the kept cursor, and again from each returned `next` until it reaches `head` (a page holds at most 1,024 positions), returns exactly the rows committed after it that the reader may see (`defra.events.delivery.visibility`): none committed before it, none twice, none missing. The journal keeps every position across the reopen, so a hidden row is passed, not lost. With all rows visible and updates to Ann and Bob before the reopen (`head` and `next` "2") and to Cy, Ann and Bob after it, `after: "2"` returns cursors "3", "4" and "5" for Cy, Ann and Bob, with `head` and `next` "5".

# `defra.events.delivery.order`: Rows come back in commit order within one collection

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["subscription::delivery::resume::a_saved_cursor_resumes_after_a_reopen_in_commit_order"]

The rows of one collection have dense cursors, from the oldest row still kept up to `head` (from 1 until a truncate without a filter drops rows, `defra.events.delivery.retention`), in the order their updates committed: updates to Ann then Bob come back as cursor "1" for Ann and "2" for Bob. Nothing orders rows across collections; each collection has its own cursors.

# `defra.events.delivery.merge-once`: A replicated update appears once

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["subscription::delivery::merge_once::a_replicated_update_appears_once", "merge_handler_tests::a_losing_branch_journals_only_a_visible_legacy_repair"]
- **Scope:** "The merge fixture injects a legacy array directly into the document and register. A Testo client cannot install these pre-upgrade bytes."

An update a replicator delivers to another node adds exactly one row to that node's `_documentUpdates`, naming the document and the CID of the update block the sender committed: `head` is "1".

A losing branch that repairs a visible legacy Blob adds one row naming the block that performed the repair. Repairing only the register adds no row.

# `defra.events.delivery.beyond-head`: A cursor past the head is refused

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["subscription::delivery::beyond_head::a_cursor_past_the_head_is_refused"]

`after` greater than the collection's `head` fails with `update cursor is beyond this node's collection head`, through the in-process client, the HTTP client and the CLI alike; it is never answered with an empty page. With one document and no update (`head` "0"), `after: "1"`, the first cursor past the head, fails this way.

# `defra.events.delivery.retention`: A row stays until its collection is truncated in full

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["subscription::delivery::retention::a_cursor_before_a_full_truncate_is_no_longer_available", "subscription::delivery::retention::a_filtered_truncate_drops_no_row", "subscription::delivery::retention::a_delete_and_a_purge_drop_no_row", "subscription::delivery::retention::a_document_recreated_after_a_full_truncate_adds_rows_again", "db::merge::chunk_update_journal::a_full_truncate_of_the_parent_drops_its_chunks_update_rows"]

The journal keeps every row until its collection is truncated without a filter: no age or row count drops a row, and a filtered truncate, a delete or a purge drops none. With updates to Ann and Bob, a truncate filtered to Ann leaves `after: "0"` returning cursors "1" for Ann and "2" for Bob, and so does deleting Ann and then purging her. A truncate without a filter drops every row up to the head it reads, the rows of the collection's `@chunk` collections included, and `head` keeps counting from where it was, so a cursor is never handed out twice: after it, updates to Ann and Bob that were cursors "1" and "2" are gone, `after: "2"` returns no entries with `head` and `next` "2", and the next update, to Cy, is cursor "3". A document created again after it with the same content and updated the same way, so with the same DocID and the same block CID as a dropped row, adds a row too: re-creating Ann and updating her to "Ann 2" is cursor "3". When a peer's update of an article's `@chunk` added cursor "1" to its chunk collection, a truncate of the article collection without a filter drops it, and `after: "0"` on the chunk collection fails as `defra.events.delivery.unavailable` says, with `read after cursor 1`.

# `defra.events.delivery.unavailable`: A cursor whose rows were dropped is refused

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["subscription::delivery::retention::a_cursor_before_a_full_truncate_is_no_longer_available"]

`after` below the oldest cursor a read can still start from fails with `update cursor is no longer available on this node: resync the collection and read after cursor <oldest>`, where `<oldest>` is the cursor just before the oldest row still kept, or `head` when no row is kept; reading after `<oldest>` then returns every row kept, with no gap. It is never answered with the rows that are left, which would skip the dropped ones silently. Through the in-process client, the HTTP client and the CLI alike: once a truncate without a filter dropped cursors "1" and "2", `after: "0"` and `after: "1"` fail with `read after cursor 2`, also after the next update adds cursor "3".

# `defra.events.delivery.visibility`: A row the reader may not see is passed, not shown

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["subscription::delivery::visibility::hidden_rows_are_passed_and_not_shown", "subscription::delivery::visibility::a_collection_without_a_policy_shows_a_deleted_documents_rows"]

In a collection with a `@policy`, `_documentUpdates` hands a reader only the rows of documents it may read that are neither deleted nor purged. A hidden row still counts: `head` and `next` move past it, the rows that are shown keep their own cursors, so the cursors of a page can skip, and no error is raised. With updates to the owner's Ann and Bob, the owner reads cursors "1" and "2", and another identity reads no entries with `head` and `next` "2". Once the owner deletes Ann, the owner reads only cursor "2", for Bob, with `head` and `next` still "2". In a collection without a policy that is not a `@chunk` collection, every row is shown to every reader, a deleted document's included.

# `defra.events.delivery.chunk`: A chunk's update rows follow its parent

- **Parents:** ["defra.events.delivery"]
- **Scenarios:** ["chunk::journal_visibility::a_parents_writes_add_no_row_to_its_chunks_update_journal", "db::merge::chunk_update_journal::a_chunks_updates_show_only_to_a_reader_of_its_parent"]

A parent's writes only create chunk documents, so they add no row to its `@chunk` collection's `_documentUpdates`: after Alice creates an article under a policy and updates its body, `_documentUpdates(collection: "Article__body_chunk", after: "0")` has `head` and `next` "0" and no entries for Alice, for Bob and for a request with no identity, while the article's own journal has `head` "1". A row a peer's update block of a chunk adds is shown only to a reader of the chunk's parent whose current text uses that chunk; any other reader is handed no entry, and `head` and `next` still move past the row.

# `defra.events.arrivals`: The arrival journal's delivery guarantees

- **Parents:** ["defra.events"]

`_documentArrivals(collection, after, limit, docID)` pages the documents that arrived in one collection, created locally or merged: `head` is the last cursor assigned (initially "0"), `next` the cursor to read after, and each entry names a `cursor` and a `docID`. Rust-only: Go has no `_documentArrivals`, so none of these requirements has a Go test.

# `defra.events.arrivals.retention`: A full truncate removes arrivals without reusing cursors

- **Parents:** ["defra.events.arrivals"]
- **Scenarios:** ["subscription::delivery::arrivals::a_full_truncate_retires_arrivals_but_not_their_cursors", "subscription::delivery::arrivals::a_filtered_truncate_keeps_arrivals", "subscription::delivery::arrivals::a_delete_and_a_purge_keep_the_public_arrival", "chunk::journal_visibility::truncating_the_parent_retires_chunk_arrivals", "db::collection::truncate_under_writers::a_failed_marker_preserves_the_survivors_arrival", "db::event::arrivals::tests::a_returning_doc_during_marking_keeps_its_ticket_across_the_cut", "db::event::arrivals::tests::legacy_arrivals_survive_reopen_until_retired", "db::event::arrivals::tests::retirement_and_append_validate_each_other", "db::event::arrivals::tests::reading_a_retired_doc_by_id_does_not_conflict_with_its_return", "db::event::arrivals::tests::cleanup_stops_at_the_retired_head"]

A truncate without a filter removes the collection's arrivals up to the head it reads, including those of its `@chunk` collections. Later arrivals keep counting from that head. A read with or without a `docID` filter skips removed cursors before applying `limit`. After Ann and Bob arrived at "1" and "2", a full truncate leaves `after: "0"` returning no entries with `next` and `head` "2". Creating Ann again with the same DocID announces her once at "3", whether the reader starts at "0" or resumes after "2". A filtered truncate keeps the arrivals, including the one for the removed document in a public collection.

In a public collection Ann's arrival remains visible at "1" after a delete and after a purge. A full truncate of the now empty collection removes the entry without resetting the head.

If Ann returns at "3" while a truncate through "2" is marking documents, her ticket remains visible at "3" with or without a DocID filter. A duplicate does not allocate another ticket.

If a deletion marker fails, a surviving document keeps its arrival at the original cursor. Arrivals announce documents, not removals: passing retired rows does not signal a resync. A consumer maintaining a projection must reconcile it with the collection after a full truncate.

# `defra.events.arrivals.visibility`: An arrival the reader may not see is passed, not shown

- **Parents:** ["defra.events.arrivals"]
- **Scenarios:** ["subscription::delivery::arrivals::hidden_arrivals_are_passed_and_not_shown", "db::read::update_visibility::arrivals::a_deleted_private_documents_arrival_is_shown_to_nobody", "db::read::update_visibility::arrivals::a_purged_private_documents_arrival_is_shown_to_nobody"]

In a collection with a `@policy`, `_documentArrivals` hands a reader only the rows of documents it may read that are neither deleted nor purged, as `_documentUpdates` does (`defra.events.delivery.visibility`). A hidden row still counts: `head` and `next` move past it and no error is raised. With Ann created by the owner and then Bob by another identity, the owner reads cursor "1" for Ann, the other identity cursor "2" for Bob, and a request with no identity no entries, each with `head` and `next` "2". The other identity reading `after: "0", limit: 1` gets no entries with `next` "1", then `after: "1", limit: 1` gets Bob. Once the owner deletes Ann, her row is shown to nobody, the owner included: the delete keeps the document registered, so its row must not become readable to everyone. The other identity still reads only Bob, with `head` and `next` "2". A purge unregisters the document and removes its history.

# `defra.events.arrivals.chunk`: A chunk's arrival follows its parent

- **Parents:** ["defra.events.arrivals"]
- **Scenarios:** ["chunk::journal_visibility::a_chunks_arrival_is_passed_for_a_reader_who_may_not_read_its_parent", "chunk::journal_visibility::without_a_policy_only_the_chunks_of_a_live_parents_text_are_shown"]

`_documentArrivals` of a `@chunk` collection hands a reader only the rows of chunks its parent's current text uses, and only when the reader may read that parent; `head` and `next` move past the others. Under a policy, Alice's five-paragraph article shows Alice cursors "1" to "5", and with `limit: 2` cursors "1" and "2" with `next` "2"; Bob and a request with no identity get no entries, with `head` "5" and `next` "2" or "5". Without a policy, an article of two paragraphs shows cursors "1" and "2" to every reader; after its body is replaced by two other paragraphs only cursors "3" and "4" are shown (`head` "4"), and a page of the first two cursors has no entries with `next` "2"; once the article is deleted no reader is shown any entry, with `head` and `next` "4".

# `defra.events.collection`: A subscription reads one collection

- **Parents:** ["defra.events"]

A GraphQL subscription whose root field is a plain collection selection reads that one collection, resolved to its stable collection ID when the stream opens, and skips another collection's updates before any query. Its leaves say which updates are delivered and which shapes are filtered.

# `defra.events.collection.own`: A subscription delivers its own collection's updates

- **Parents:** ["defra.events.collection"]
- **Scenarios:** ["subscription::with_collection::a_root_collections_update_is_delivered", "subscription::with_collection::a_merged_update_of_the_subscribed_collection_is_delivered"]

An update of the subscribed collection is delivered as before, a merge included. A merge replicated from a peer running a patched version carries that version's ID in the update's `collection_id` and the stable ID only in its `observation_collection_id`, which is what the filter compares; comparing `collection_id` would drop it.

# `defra.events.collection.root`: A relation or `_join` selection reads its root collection

- **Parents:** ["defra.events.collection"]
- **Scenarios:** ["subscription::with_collection::a_relations_collection_update_is_not_delivered", "subscription::with_collection::a_joined_collections_update_is_not_delivered"]

A selection that reaches other collections through relations or a `_join` still reads its root collection alone: the query each update runs is scoped to the changed document of that collection, so it can return rows only for that collection's documents. A write of the related or joined collection is delivered as nothing, with or without the filter.

# `defra.events.collection.unfiltered`: A selection naming no collection keeps every update

- **Parents:** ["defra.events.collection"]
- **Scenarios:** ["subscription::with_collection::a_commits_subscription_stays_unfiltered", "subscription::with_collection::a_live_views_subscription_skips_no_source_update"]

An open `_commits` subscription keeps every update. A view is not filtered either: its rows come from its source query, and a write of a source collection carries the source's collection ID, so a subscription on a live view skips no update (Go filters a view by its own ID; this keeps what a view's subscription received before the filter). Query-only roots do not open subscriptions (`defra.events.subscription.roots`). A stream whose collection lookup fails transiently when it opens keeps every update for its life rather than going silent; a name the schema does not hold is refused at open.

# `defra.events.collection.skip-other`: A subscription skips another collection's update

- **Parents:** ["defra.events.collection"]
- **Scenarios:** ["subscription::with_collection::a_subscription_receives_no_result_for_another_collections_update", "subscription::with_collection::another_collections_update_is_skipped_before_its_query", "subscription::unsupported_shapes::underscore_collection_skips_another_collections_update"]

A GraphQL subscription whose root field is a plain collection selection receives no result for an update another collection published, and runs no query for it. The filters run in order, origin first: an update that reaches the collection filter and comes from another collection is skipped before the query is built, counted (`query::subscription::skipped_updates`) and traced; one the origin filter (`defra.events.origin.skip-own`) already skipped is neither counted nor traced as a collection skip. The collection filter never skips an update of its own collection, a chunk rebuild and a merge included. Go filters a subscription by collection the same way for a plain `Select` (`#4909`); it filters `_commits` not at all, and neither does this.

# `defra.events.origin`: A client's own writes, tagged by origin

- **Parents:** ["defra.events"]

A request may carry an origin tag the client picks for itself: the `x-defradb-origin` header over HTTP, `Node::with_origin` through the embedded API. An empty header names no origin. The update events a tagged request's creates, updates and deletes publish carry the tag; an event merged from a peer, or made by an untagged request, carries none. The tag names a client, not an identity, so several clients acting as one identity are told apart. Rust-only: Go has no origin tag and ignores the header, so its subscriptions receive every update.

# `defra.events.origin.skip-own`: A subscription skips the updates of its own origin

- **Parents:** ["defra.events.origin"]
- **Scenarios:** ["subscription::with_origin::a_subscription_skips_the_updates_its_own_origin_made"]

A GraphQL subscription sent with an origin tag receives no result for an update whose event carries the same tag, and runs no query for it; it receives every other update as a subscription without a tag does. With one subscription tagged `writer` and one untagged open on `User`, a create of John (age 27) and an update of him to age 28 both tagged `writer`, a create of Addo (31) tagged `another-writer` and an untagged create of Kim (40): the untagged subscription receives John 27, John 28, Addo 31 and Kim 40, in that order; the `writer` subscription receives only Addo 31 and Kim 40. No request is refused for its tag.
