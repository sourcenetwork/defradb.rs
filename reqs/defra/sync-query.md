# `defra.sync_query`: A node keeps a prolly tree of each registered query's documents

- **Parents:** ["defra"]

A sync query is one collection and a filter on that collection's own fields. A node that registers one keeps a prolly tree of the documents that match it. Two nodes compare the roots of the same query to find which documents differ (#4044). This part covers registering a query and keeping its tree current on one node. Comparing trees between nodes and the client surfaces come in later parts of #4044, so until then these behaviours are tested through the database API in the `db` crate.

# `defra.sync_query.register`: Registering a query returns an ID every node computes alike

- **Parents:** ["defra.sync_query"]
- **Scenarios:** ["db::sync_query::register::a_registration_returns_the_query_and_refuses_an_unknown_collection", "db::sync_query::register::a_view_takes_no_query", "db::sync_query::register::a_dagless_collection_takes_no_query"]

`add_sync_query(collection, filter)` registers a query on the collection named `collection`, with `filter` given as GraphQL filter JSON, and returns the query: its ID, the collection's name and ID, the filter, and its state. An unknown collection fails with `collection '<name>' not found`. A view or an embedded type, whose rows are not documents of their own, fails with `collection '<name>' stores no documents of its own: a sync query needs one that does`. A `@dagless` collection, which keeps no commit history, fails with `collection <name> is @dagless: it keeps no commit history, which a sync query needs`. A refused registration registers nothing.

# `defra.sync_query.register.id`: The same query has the same ID on every node

- **Parents:** ["defra.sync_query.register"]
- **Scenarios:** ["db::sync_query::register::two_nodes_give_one_query_the_same_id_whatever_its_key_order"]

A query's ID is 64 lowercase hex characters: the SHA-256 of the collection's ID, the filter in a canonical form, and the tree's format (its leaf encoding version, a chunk target of 32 and a 64 KiB chunk limit). The canonical form ignores the order of an object's keys and writes a number the way the filter compares it: `1` and `1.0` are one value, and so are `0.0` and `-0.0`. Two nodes that register the same collection and filter therefore get the same ID, whatever order the filter's keys came in. A different collection, filter or format gives a different ID.

# `defra.sync_query.register.again`: Registering a query twice returns the same query

- **Parents:** ["defra.sync_query.register"]
- **Scenarios:** ["db::sync_query::register::registering_twice_returns_the_registered_query"]

Registering a query that is already registered on the node changes nothing and returns the registered query, with its current state. Registering it again after it was removed starts a new tree from scratch.

# `defra.sync_query.register.filter`: A filter outside the supported shape is refused

- **Parents:** ["defra.sync_query.register"]
- **Scenarios:** ["db::sync_query::register::a_filter_outside_the_supported_shape_is_refused"]

A filter is an object whose keys are the collection's own scalar fields (`_docID` among them) or `_and`, `_or` and `_not`. A field takes an object of operators: `_eq`, `_ne`, `_gt`, `_gte`, `_lt`, `_lte`, `_in` and `_nin`, where `_in` and `_nin` take an array, and `_gt`, `_gte`, `_lt` and `_lte` take a number, a string or null. `_and` and `_or` take an array of filters, and `_not` takes a filter. An empty object matches every document. The filter is checked against the collection's active version as the registration reads it in its own transaction, so a schema change that commits first is checked against. Anything else is refused with `invalid sync query filter: <reason>`, where the reason is one of:
- `the filter must be an object` (also for a non-object inside `_and`, `_or` or `_not`);
- `unknown field <name>` (a field the collection's active version does not have);
- `field <name> is not a scalar` (a relation, object or list field);
- `field <name> takes an object of operators` (a field given anything but an object);
- `unsupported operator <op> on field <name>`;
- `<op> takes an array` (`_and`, `_or`, `_in` or `_nin` given something else);
- `the value of <op> on field <name> does not fit its kind`;
- `<op> on field <name> takes a number or a string` (an ordering operator given anything else, or a string on a JSON field);
- `the filter nests deeper than 49 levels` (`_and`, `_or` and `_not` nested more than 49 deep, the deepest a query's filter evaluates).

# `defra.sync_query.register.caps`: A collection has at most 16 queries and a node at most 256

- **Parents:** ["defra.sync_query.register"]
- **Scenarios:** ["db::sync_query::register::a_collection_takes_16_queries_and_a_node_256"]

Registering a 17th query on one collection fails with `too many sync queries on collection <name>: at most 16`. Registering a 257th query on a node fails with `too many sync queries on this node: at most 256`. A query being removed still counts until its removal finishes. Registering a query that is already registered never fails on a cap.

# `defra.sync_query.list`: The node lists its queries

- **Parents:** ["defra.sync_query"]
- **Scenarios:** ["db::sync_query::register::the_node_lists_its_queries_by_id"]

`list_sync_queries()` returns every registered query that has not been removed, ordered by ID, each with its collection's name and ID, its filter and its state.

# `defra.sync_query.remove`: Removing a query drops its tree

- **Parents:** ["defra.sync_query"]
- **Scenarios:** ["db::sync_query::removal::a_removed_query_loses_its_tree_and_its_keys"]

`remove_sync_query(id)` removes the query at once: it no longer appears in the list, writes stop noting work for it, and its status fails as an unknown query. The drain then deletes its tree's root, its member index and its log's entries, in bounded pages, and node reclaim deletes the tree's nodes no other tree shares. An unknown ID fails with `sync query not found: <id>`; so does an ID that is not 64 hex characters.

# `defra.sync_query.remove.collection`: Deleting a collection removes its queries

- **Parents:** ["defra.sync_query.remove"]
- **Scenarios:** ["db::sync_query::removal::deleting_a_collection_removes_its_queries", "db::sync_query::removal::a_collection_that_keeps_a_version_keeps_its_queries"]

Deleting a collection's last version, whether by deleting the collection or the version, removes every query on it in the same transaction, as `remove_sync_query` does: they leave the list, and the drain deletes their trees' keys; until it has, they count toward the caps. While any version of the collection remains, its queries stay registered; with no active version they are listed under the collection's name at their registration, and their trees wait for a version to be active again.

# `defra.sync_query.tree`: The tree holds exactly the live documents that match

- **Parents:** ["defra.sync_query"]
- **Scenarios:** ["db::sync_query::tree::the_tree_holds_each_matching_document_at_its_heads", "db::sync_query::tree::null_document_id_and_deep_filters_match_as_queries_do", "db::sync_query::tree::an_explicit_transaction_lands_in_the_tree_only_when_it_commits"]

Once the drain has applied every write, a query's tree holds one entry per live document of the collection that matches the filter, and nothing else. A document matches as a query with the same filter would match it: a field the document lacks is null, and `_docID` is the document's ID. Writes never wait for the tree: each one notes its documents for the drain, which applies them in pages in the background. A write in an explicit transaction reaches the tree once the transaction commits, and never if it is discarded.

# `defra.sync_query.tree.entry`: An entry is the document's ID and its merged heads

- **Parents:** ["defra.sync_query.tree"]
- **Scenarios:** ["db::sync_query::tree::the_tree_holds_each_matching_document_at_its_heads", "db::sync_query::tree_merge::a_merge_that_changes_only_the_heads_updates_the_entry"]

An entry's key is the document's ID in binary (17 bytes). Its value is the document's merged composite heads: the byte `0x01`, the number of heads as an unsigned varint, then each head's CID as its length (an unsigned varint) followed by its bytes, sorted by those bytes with duplicates removed. Two nodes with the same documents at the same heads therefore have the same tree and the same root, whatever order the writes came in.

# `defra.sync_query.tree.update`: An update moves a document into or out of the tree

- **Parents:** ["defra.sync_query.tree"]
- **Scenarios:** ["db::sync_query::tree::an_update_moves_a_document_into_and_out_of_the_tree"]

A document that an update makes match enters the tree; one that an update makes stop matching leaves it; one that still matches gets its new heads. The filter is evaluated on the document migrated to the collection's active version.

# `defra.sync_query.tree.merge`: A merged commit updates the entry

- **Parents:** ["defra.sync_query.tree"]
- **Scenarios:** ["db::sync_query::tree_merge::a_merge_that_changes_only_the_heads_updates_the_entry", "db::sync_query::tree_merge::a_merged_counter_operation_moves_the_document_into_the_tree"]

A commit merged from a peer updates the document's entry with the new heads, including a commit whose field values all lose to the local ones or that changes no field, since it still changes the heads. A field block merged on its own, such as a counter's operation, moves the document into or out of the tree when it changes whether the document matches.

# `defra.sync_query.tree.removal`: Delete, purge and truncate take the document out

- **Parents:** ["defra.sync_query.tree"]
- **Scenarios:** ["db::sync_query::tree::delete_purge_and_truncate_take_documents_out", "db::sync_query::tree::a_document_created_during_a_truncate_leaves_the_tree"]

Deleting a document takes it out of the tree. So do purging it and truncating its collection, which also drop the mapping from the document's short ID to its ID. A document created while its collection is being truncated, whose value the truncate deletes, leaves the tree too.

# `defra.sync_query.tree.backfill`: The documents that existed at registration are in the tree

- **Parents:** ["defra.sync_query.tree"]
- **Scenarios:** ["db::sync_query::tree::the_documents_that_existed_at_registration_are_backfilled_after_a_restart"]

A query registered on a collection that already holds documents gets every matching one in its tree. The backfill runs as the drain's first work for the query, in bounded pages, and resumes after a restart from the last page it finished.

# `defra.sync_query.tree.migration`: A migration of the stored documents backfills again

- **Parents:** ["defra.sync_query.tree"]
- **Scenarios:** ["db::sync_query::tree::switching_the_active_version_backfills_again_and_keeps_the_filtered_fields", "db::sync_query::tree::patching_a_field_into_the_active_version_backfills_again", "db::sync_query::tree::activating_a_version_in_place_backfills_again", "db::sync_query::tree::adding_an_active_version_backfills_again", "db::sync_query::tree::setting_a_migration_backfills_again", "db::sync_query::tree::changing_a_transform_in_place_backfills_again"]

A change that alters the documents' migrated values without writing them, namely setting the active version, activating a version or changing a transform by patch, setting a migration, or a patch that adds a version, restarts the backfill of every query on the collection in the same transaction. The query reports `backfilling` until the drain has read every document again, and its root is not complete until then.

# `defra.sync_query.tree.race`: A write that races a registration is in the tree

- **Parents:** ["defra.sync_query.tree"]
- **Scenarios:** ["db::sync_query::tree::a_write_that_read_the_registrations_before_a_registration_runs_again"]

A write that commits while a query is being registered is either in the backfill or noted for the drain, never in neither: every write reads the collection's registrations in its own transaction, so a registration that commits first makes the write run again and note its documents.

# `defra.sync_query.status`: A query reports how current its tree is

- **Parents:** ["defra.sync_query"]
- **Scenarios:** ["db::sync_query::tree::status_reports_the_waiting_documents_and_a_complete_root"]

`sync_query_status(id)` returns the query's state (`backfilling` or `live`), its tree's root as 64 lowercase hex characters (none while the tree is empty), the number of noted documents the drain has not applied yet, and whether the root is complete. A root is complete once the backfill has finished, no noted document waits, and no document failed to apply; only a complete root stands for every write the node has committed.

# `defra.sync_query.schema_patch`: A filtered field cannot be dropped or renamed

- **Parents:** ["defra.sync_query"]
- **Scenarios:** ["db::sync_query::tree::a_filtered_field_cannot_be_dropped_or_renamed", "db::sync_query::tree::switching_the_active_version_backfills_again_and_keeps_the_filtered_fields", "db::sync_query::tree::patching_an_older_version_cannot_activate_one_without_a_filtered_field"]

A schema patch, including one of an older version that the patch makes active, or setting the active version, that leaves the active version without a field a registered query's filter names, or with one the filter's values no longer fit, is refused with `cannot drop or rename field <field>: sync query <id> filters on it`. Removing the query first lets the change through.
