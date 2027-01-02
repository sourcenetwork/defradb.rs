# `defra.dagless`: Collections that keep only the current state

- **Parents:** ["defra"]

A normal collection keeps every document's full commit history, which is what sync, `_commits` and reads at a commit are made of. `@dagless` declares a collection that keeps each document's current state only, for data that stays on one node and needs none of these. It takes less disk and writes faster. Other collections of the same database are unaffected. Go has no such collection.

# `defra.dagless.directive`: Declaring a dagless collection

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::the_directive_is_recorded_and_makes_another_collection"]

`type User @dagless { name: String }` records `"IsDagless": true` in the collection definition; a collection without the directive has no such field, and keeps the collection ID, version ID and document IDs it had. The flag is part of the definition's identity: `type User { name: String }` and `type User @dagless { name: String }` are two collections with different IDs, so a peer's documents of the first can never land in the second. A peer that learns a dagless definition from another node holds it as dagless.

On a view `@dagless` means something else, though close: it sets how this node stores the view's output, is no part of the view's identity, and can be patched (`defra.view.settings.storage.dagless_directive`).

The flag is set when the collection is created. A patch that changes it fails with `mutating IsDagless is not supported. Collection: User`.

# `defra.dagless.refused`: Features that need the commit history

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::patch::stored_documents_read_and_migrate_at_a_new_version", "dagless::peers::it_is_never_replicated", "dagless::refused::a_definition_that_needs_history_is_refused", "dagless::refused::an_operation_that_needs_commits_is_refused", "dagless::refused::a_downsampled_view_of_it_is_refused", "client_create_graph::client_signing_names_a_dagless_collection", "collection_block_links::a_collection_block_for_a_dagless_collection_is_refused", "db::sync_query::register::a_dagless_collection_takes_no_query"]

Some features are made of commits, so a dagless collection can't have them. Declaring one with `@branchable`, `@governed`, `@retention`, `@downsample`, `@chunk` or `@encryptedIndex` fails with `invalid @dagless collection: @branchable needs the commit history. Collection: User`, naming the directive. A field with a CRDT other than `lww`, `pncounter` and `pcounter` fails with `invalid @dagless collection: a CRDT other than lww, pncounter and pcounter needs the commit history. Collection: User`, also when a patch adds the field.

An operation that needs commits fails with `collection User is @dagless: it keeps no commit history, which <operation> needs`, and changes nothing. `<operation>` is `field encryption` for a create or update that asks for document or field encryption, `a read at a commit` for a query with a `cid` argument, an empty list too, `_documentArrivals` or `_documentUpdates` for those queries, `replication` when the collection is named for a replicator or a P2P collection subscription, `a downsampled view` for a `@downsample` view that reads it, `a document sync` when it is named in a sync request, `a sync query` for registering a sync query on the collection, `a merge` for a commit a peer sends for it, `client signing` when a client prepares its own signature for a create, update or delete, and `a block backup` for a block (CAR) export that names it or that covers every collection. A node that signs its documents doesn't sign a dagless collection's, since there is no block to sign.

# `defra.dagless.write`: Creating and updating documents

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::write::the_last_write_is_what_a_document_holds", "dagless::write::the_same_content_is_created_once", "dagless::write::a_counter_adds_up_every_increment", "dagless::write::a_transaction_commits_or_discards_its_writes_together", "dagless::write::a_transaction_conflicts_with_a_delete_of_what_it_read", "dagless::write::documents_survive_a_restart_and_a_truncate_removes_them"]

Creates and updates take the same input and return the same results as on any collection. A document's ID is derived from the collection and the document's content: creating the same content twice fails as it does on any collection, and the same content has another ID than in a collection that isn't dagless. An `lww` field holds the last value written, whatever the values compare to: setting `score` to 9, then to 1 reads 1. Of two updates that overlap, either may be the one that stays, as on any collection. Reads and writes in a transaction conflict with concurrent writes as they do on any collection: a transaction that read a document fails to commit once another has deleted it. A `pncounter` or `pcounter` field adds up every increment, also those of concurrent writers. A negative value for a `pcounter` fails with `value cannot be negative`, in a create too.

`_commits` returns nothing for the documents, and their `_version` is an empty list.

# `defra.dagless.delete`: Deleting documents

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::write::a_transaction_commits_or_discards_its_writes_together", "dagless::write::a_deleted_document_leaves_nothing_and_can_be_created_again", "dagless::write::documents_survive_a_restart_and_a_truncate_removes_them", "truncate_under_writers::a_truncate_finishes_when_a_dagless_document_is_deleted_under_it"]

A delete removes the document from disk, with its index entries. Nothing marks that it existed: `showDeleted: true` doesn't return it, and the same content can be created again, under the same document ID. A truncate removes every document, also while others are being deleted.

# `defra.dagless.query`: Querying documents

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::query::indexes_follow_updates_and_deletes", "dagless::query::relations_and_views_read_it", "dagless::query::a_stored_view_shows_updates_after_a_refresh", "dagless::query::a_document_read_at_a_commit_shows_the_current_related_one", "dagless::query::a_subscription_delivers_creates_and_updates"]

Filters, ordering, limits, aggregates, relations, views and every index kind (ordered, unique, full-text and vector) answer as they do for a collection that isn't dagless and holds the same documents. A stored view over a dagless collection keeps its output as plain rows whether its `ViewStorage` is `Dagless` or `Materialized`, so each refresh shows every document as it is then: with `UserView` over `User { name }`, updating `John` to `Johnny` and refreshing returns `Johnny`. It does not sync (`defra.view.sync.eligibility.dagless_source_refusal`). A GraphQL subscription delivers the document at each creation and update, as it is when the event is delivered: after two quick updates, both events may show the second. A document deleted before one of its events is delivered is left out of it, so that event is not delivered. A subscription with `showDeleted: true` delivers nothing for a deletion, since no document is left to show, and one to `_commits` delivers nothing. A document of another collection read at a commit, by a `cid` query or a subscription, shows the dagless document it points at as it is now.

# `defra.dagless.access`: Access control

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::access::a_document_is_its_creators_also_when_created_again", "dagless::access::a_delete_ends_its_owner_and_grants", "dagless::access::a_subscription_delivers_only_what_its_subscriber_may_read"]

A dagless collection takes a `@policy` like any other. A document created with an identity belongs to it: a caller without the permission doesn't see it, and can't update or delete it. A delete also ends the document's owner and grants on the local access control: the same content created again belongs to whoever creates it, and a reader of the deleted document is not one of the new. An external provider treats the deletion as one in any other collection. A document created without an identity is public, on a node in Vera mode too. A subscription delivers only documents its caller may read, and delivers one when a grant lets the caller read it.

# `defra.dagless.patch`: Patching and migrating the definition

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::patch::stored_documents_read_and_migrate_at_a_new_version"]

A patch can add fields to a dagless collection, and the documents already stored read back with the new field null and can be updated. A lens migration between two versions applies to its documents as it does on any collection.

# `defra.dagless.p2p`: Dagless collections on a node with peers

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::peers::it_is_never_replicated"]

A node can hold dagless collections beside collections it replicates. Its writes to them reach no peer. A replicator added without naming collections covers every collection that isn't dagless.

# `defra.dagless.backup`: Backing up dagless collections

- **Parents:** ["defra.dagless"]
- **Scenarios:** ["dagless::backup::a_store_backup_holds_it_and_a_block_backup_is_refused"]

A store backup holds dagless collections with the rest of the store, and a store restored from it serves them. A block backup of a node that has one fails, naming the collection, rather than leaving its documents out; an export that names only other collections works.
