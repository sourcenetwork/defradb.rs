# `defra.chunk`: Chunked String fields

- **Parents:** ["defra"]

A `@chunk` String field is split into a generated read-only chunk collection. The parent gets no generated field: readers cut its text to find the chunks it uses. A String field may use the default LWW register or the Text CRDT; a Text CRDT field's chunks are rebuilt from the text its merged blocks produce.

# `defra.chunk.cutter`: The cutter interface

- **Parents:** ["defra.chunk"]

A cutter is a way of cutting a chunked field's text: it has a name, a version, and a `cut` that returns the chunks a text cuts into. A `@chunk` field records the name of the cutter that cuts it, and every path that cuts or checks a field's chunks asks for that cutter rather than cutting by itself. The built-in text cutter is the default provider and cuts exactly as the text was cut before the interface existed.

# `defra.chunk.cutter.interface`: A cutter has a name, a required version and one way of cutting

- **Parents:** ["defra.chunk.cutter"]
- **Scenarios:** ["chunk::declare_cutter::chunk_cuts_the_text_it_names", "chunk_cutter::a_field_cuts_with_the_cutter_the_node_registers", "chunk_cutter::a_node_without_the_cutter_refuses_the_definition", "chunk_cutter::a_cutter_registered_twice_fails_the_build", "cutter::the_cutter_a_definition_names_is_the_text_one", "cutter::the_text_cutter_reports_the_definitions_version"]
- **Scope:** "the cutter's own name and version are crate-test matters: `cutter::` is `chunk-split`'s test binary, which no testo client reaches, and the testo test `chunk::declare_cutter::` checks that a node cuts with the cutter its definition names, not what that cutter reports about itself; a testo client builds its node itself and so cannot register a cutter, which is what the `chunk_cutter::` tests of `defra-node` do"

A cutter reports the name a field definition writes for it and the version of its rules, and cuts a text into the chunks' `start`, `end`, `text` and `hash`. Both are required of every cutter: there is no unnamed and no unversioned cutter. A node cuts with the cutters it is built with: the built-in `text` and the cutters a provider registered on its builder under the name a definition writes. So a provider outside the node adds one, by registering it, with no change to the node. A definition naming a cutter the node was not built with is refused, and the refusal lists the names the node has. Two nodes cut a text alike only on the same name and version.

# `defra.chunk.cutter.default`: The text cutter is the default provider and cuts as before

- **Parents:** ["defra.chunk.cutter"]
- **Scenarios:** ["cutter::the_text_cutter_cuts_where_the_splitter_cuts", "db::chunk::config::a_parsed_field_cuts_with_the_text_cutter", "chunk::cutter_default::a_field_that_names_no_cutter_cuts_as_text_did_before"]
- **Scope:** "the `cutter::` and `db::` checks are crate tests, not testo: the first is `chunk-split`'s test binary and the second `db`'s, and each compares cutters in memory, which no testo client does; the testo test `chunk::cutter_default::` reads the chunks an unnamed field's text was cut into, which is what a client sees"

A field that names no cutter cuts with the built-in text cutter, whose name is `text`, and whose version is the splitter version the field records. It gives the chunks the text was cut into before cutters were named: for the same text and settings, the same `start`, `end`, `text`, `hash`, chunk IDs and chunk count, so a chunk written before the interface existed is found again after it.

# `defra.chunk.cutter.identity`: The cutter is part of the definition, and naming none changes nothing

- **Parents:** ["defra.chunk.cutter"]
- **Scenarios:** ["ipld::tests::the_default_cutter_leaves_the_delta_bytes_unchanged", "ipld::tests::the_cutter_changes_the_delta_bytes", "ipld::tests::an_explicit_default_cutter_decodes", "chunk_validation_tests::the_cutter_is_part_of_the_identity", "chunk_validation_tests::the_stored_record_omits_the_default_cutter", "chunk_validation_tests::changing_the_cutter_is_refused", "db::merge::chunk_definition_guard::a_patch_that_changes_the_cutter_is_rejected", "db::chunk::sync::tests::a_write_to_a_field_whose_cutter_this_node_lacks_is_refused", "chunk::declare_unknown_cutter::chunk_is_refused_with_a_cutter_this_node_lacks"]
- **Scope:** "the encoding, definition and merge checks are crate tests, not testo: `ipld::tests::` are `defra-core`'s unit tests, `chunk_validation_tests::` is `schema`'s test binary and `db::merge::chunk_definition_guard::` and `db::chunk::sync::tests::` are `db`'s, and each builds the definition's bytes, identity or patch by hand, or a peer's definition, which no testo client does; the refusal a client sees when it declares such a cutter is the testo test `chunk::declare_unknown_cutter::`"

A field's `@chunk` definition records the cutter that cuts it, beside its `maxChars`, `overlap` and splitter version. The default `text` is left out of the stored definition, so a definition written before cutters were named reads back as the text cutter with the same bytes, the same collection ID and the same chunks; only another cutter is written out, and it changes both the definition's bytes and its ID, since another cutter cuts other chunks. A patch that names another cutter fails with an error containing `Changed: the @chunk cutter`: a field's cutter and splitter version cannot change, so another cutter is a new field or a new collection. A definition naming a cutter this node does not provide is refused when its chunks are cut or checked: a local declaration is refused as `defra.chunk.declare.unknown_cutter` says, and a definition received from a peer is kept as written and its text writes and merges fail until the node provides that cutter.

# `defra.chunk.cutter.hash`: A cutter's chunk hash must be its text's

- **Parents:** ["defra.chunk.cutter"]
- **Scenarios:** ["chunk::cutter_hash::a_chunk_a_misreporting_cutter_rebuilds_is_refused", "db::chunk::sync::tests::a_chunk_whose_hash_is_not_its_texts_is_refused", "db::chunk::sync::tests::a_rebuilt_chunk_whose_hash_is_not_its_texts_is_refused", "db::chunk::follow::a_parent_whose_cutter_misreports_its_hash_fails_the_sync", "db::merge::chunk_delete::a_chunk_delete_whose_parents_cutter_misreports_its_hash_is_refused", "p2p::sync::doc_sync_ids::tests::a_failed_follower_lookup_fails_the_request", "p2p::sync::doc_sync_ids::tests::a_failed_follower_lookup_fails_a_follower_page", "p2p::sync::coordinator::access_tests::a_doc_sync_follower_failure_reaches_the_requester"]
- **Scope:** "the `db::` checks are crate tests, not testo: they install a misreporting cutter in memory and drive `plan_chunks`, a merge's rebuild, a follower lookup and a peer's chunk delete directly, which no testo client configures; the `p2p::sync::doc_sync_ids::tests::` and `p2p::sync::coordinator::access_tests::` checks are crate tests too, driving follower listing with a head provider that fails, which no testo client configures; the testo test `chunk::cutter_hash::` builds its own node with a misreporting cutter and merges a Text CRDT edit, which is what a client sees"

A chunk a cutter cuts must report the hash of its text, since a peer refuses a chunk whose hash is not its text's. Every path that cuts a chunked field's text with its cutter to write, rebuild, sync or judge a peer's chunk checks that before anything is stored, sent or deleted: an edit's write, a merge's rebuild of a Text CRDT field's chunks, a document sync's cut of the parent's current text, and the parent-state cut that judges a peer's chunk create, chunk delete or late old-generation chunk. A chunk whose `hash` is not `text_hash` of its text fails the write or the merge, and fails the sync or peer's chunk judgement that cut it, with `@chunk cutter for {collection}.{field} returned a chunk whose hash {hash} is not its text's`, and nothing is stored, sent or deleted. A document sync whose follower lookup fails sends an error reply with `document sync failed` and no results, and fails the request. A query's cut of a parent's text to decide which stored chunks it shows does not fail the query; it hides every chunk the cut does not report.

# `defra.chunk.declare`: Declaring a chunked field

- **Parents:** ["defra.chunk"]

What `@chunk` generates, and where it is allowed.

# `defra.chunk.declare.collection`: A `@chunk` field generates a chunk collection

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_collection::chunk_generates_a_queryable_collection"]

Adding `type Article { title: String body: String @chunk(maxChars: 64) }` creates the collection `Article__body_chunk`, which is queryable. Before any document is added, `Article__body_chunk { _docID _sourceID text hash }` returns `[]`.

# `defra.chunk.declare.definition`: The chunk collection is listed with its source

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_definition::the_chunk_collection_is_listed_with_its_source"]

Listing the collections named `Article__body_chunk` returns one active, materialized collection whose `ChunkOf` is `{"Collection": "Article", "Field": "body"}`, with the fields `_docID`, `_sourceID`, `hash`, `source`, `sourceCID` and `text` and an index on `_sourceID`, `hash` and `sourceCID`. The CLI cannot list by name, so this is not checked there.

# `defra.chunk.declare.string_only`: `@chunk` is refused off a non-text field

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_string_only::chunk_is_refused_off_a_string_field"]

Adding `type Counter { n: Int @chunk }` fails with `@chunk is only allowed on a String field with the LWW or Text CRDT. Field: Counter.n`.

# `defra.chunk.declare.text_shared`: A Text CRDT chunk field has no writer-owned vector or key

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::write_text_crdt::text_chunk_fields_cannot_be_embedded_or_encrypted", "chunk::write_text_crdt::text_chunk_writes_refuse_inherited_document_encryption"]

A Text CRDT field cannot combine `@chunk` with an `@embedding` over that field: adding `body: String @chunk(maxChars: 64) @crdt(type: text)` and an embedding with `fields: ["body"]` fails with `@chunk on a Text CRDT field cannot have an @embedding. Field: Note.body`. Adding or updating a document to that schema with document encryption, inside or outside an explicit transaction, fails with `@chunk on a Text CRDT field cannot be encrypted. Field: Note.body`. The same refusal applies when the update inherits document encryption, and committing a transaction after the refusal leaves the earlier document and chunks unchanged. A writer-owned vector or key cannot build a chunk of a text that no writer produced.

# `defra.chunk.declare.underscore_name`: A field whose name starts with `_` can be chunked

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_underscore_name::a_field_whose_name_starts_with_an_underscore_is_chunked"]

Adding `type Note { _x: String @chunk }` creates the collection `Note___x_chunk`. Adding a `Note` with `_x` set to `Some text.` gives one chunk whose `text` is `Some text.`.

# `defra.chunk.declare.unknown_argument`: `@chunk` refuses an argument it does not take

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_unknown_argument::chunk_is_refused_with_an_unknown_argument"]

Adding `type Note { body: String @chunk(size: 100) }` fails with `@chunk has no argument size. It takes maxChars, overlap and cutter. Field: Note.body`. Nothing is stored: `type Note { body: String }` can be added afterwards.

# `defra.chunk.declare.repeated_argument`: `@chunk` refuses an argument given twice

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_repeated_argument::chunk_is_refused_with_an_argument_given_twice"]

Adding `type Note { body: String @chunk(maxChars: 64, maxChars: 10) }` fails with `@chunk has maxChars twice. Field: Note.body`. Nothing is stored: `type Note { body: String }` can be added afterwards.

# `defra.chunk.declare.cutter`: `@chunk` cuts with the cutter it names

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_cutter::chunk_cuts_the_text_it_names"]

`@chunk` takes a `cutter` naming how the field's text is cut, and a field that names none cuts with `text`. Adding `type Note { body: String @chunk(cutter: "text") }` and then a `Note` whose `body` is `Some text.` gives the collection `Note__body_chunk` and one chunk whose `text` is `Some text.`, the same chunks the unnamed cutter gives.

# `defra.chunk.declare.unknown_cutter`: `@chunk` refuses a cutter it cannot cut with

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_unknown_cutter::chunk_is_refused_with_a_cutter_this_node_lacks", "chunk::declare_unknown_cutter::chunk_is_refused_with_a_cutter_that_is_not_a_string"]

Adding `type Note { body: String @chunk(cutter: "scenes") }` fails with `@chunk cutter 'scenes' is not provided by this node, which provides 'text'. Upgrade the node to write or check these chunks. Field: Note.body`. Adding `type Note { body: String @chunk(cutter: 5) }` fails with `@chunk cutter must be a string. Field: Note.body`. Nothing is stored either way: `type Note { body: String }` can be added afterwards.

# `defra.chunk.declare.once`: `@chunk` may appear once on a field

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_once::a_second_chunk_on_one_field_is_refused"]

Adding `type Note { body: String @chunk(maxChars: 64) @chunk(maxChars: 100) }` fails with `@chunk can only be used once on a field. Field: Note.body`. Nothing is stored: `type Note { body: String }` can be added afterwards.

# `defra.chunk.declare.no_view`: `@chunk` is refused in a view

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_no_view::chunk_is_refused_in_a_view_and_nothing_is_stored"]

A view's documents come from its query, so it has no writes to cut chunks on. Adding a view over `Source { title body }` with the SDL `type SourceView { title: String body: String @chunk(maxChars: 64) }` fails with `@chunk is not allowed in a view. Field: SourceView.body`. Nothing is stored: `type SourceView { title: String } type SourceView__body_chunk { text: String }` can be added afterwards.

# `defra.chunk.declare.already_exists`: Re-adding a chunked type fails like a plain one

- **Parents:** ["defra.chunk.declare"]
- **Scenarios:** ["chunk::declare_already_exists::re_adding_a_chunked_type_reports_that_the_collection_already_exists"]

Adding the `Article` schema with `body: String @chunk(maxChars: 64)` a second time fails with `collection already exists. Name: Article`, the same error as re-adding a type without `@chunk`.

# `defra.chunk.protect`: Chunks are read-only for users

- **Parents:** ["defra.chunk"]

Users cannot write a chunk collection.

# `defra.chunk.protect.no_mutations`: The chunk collection has no mutations

- **Parents:** ["defra.chunk.protect"]
- **Scenarios:** ["chunk::protect_no_mutations::generated_collection_has_no_mutations"]

The GraphQL mutation type has the mutations of `Article` and none for `Article__body_chunk`.

# `defra.chunk.protect.api_writes`: The collection API cannot write chunks

- **Parents:** ["defra.chunk.protect"]
- **Scenarios:** ["chunk::protect_api_writes::the_collection_api_cannot_write_chunks"]

Adding a document to `Article__body_chunk` fails with `Article__body_chunk holds the chunks of Article.body and is written only by writes to Article`. After this failure `Article__body_chunk` holds only the chunk of the article's own text `Some text.`.

# `defra.chunk.protect.admin_ops`: Admin operations cannot change the chunk collection

- **Parents:** ["defra.chunk.protect"]
- **Scenarios:** ["chunk::protect_admin_ops::index_changes_to_the_chunk_collection_are_refused", "chunk::protect_admin_ops::collection_changes_to_the_chunk_collection_are_refused"]

Creating an index or an encrypted index on `Article__body_chunk`, or dropping its generated index, fails with `Article__body_chunk holds the chunks of Article.body and is changed only through Article`, and the generated index is still listed. Making its version active and setting a migration from it fail with the same error. An index on `Article` is still created. Truncating `Article__body_chunk` is covered by `defra.chunk.protect.chunk_documents`.

# `defra.chunk.protect.rename`: A patch cannot rename a parent or its chunk collection

- **Parents:** ["defra.chunk.protect"]
- **Scenarios:** ["chunk::protect_rename::renaming_the_parent_or_the_chunk_collection_is_refused"]

Chunks find their parent by name. A patch that renames `Article` to `Story`, or `Article__body_chunk` to `Story`, fails with an error containing `Changed: the collection name`.

# `defra.chunk.protect.chunk_documents`: Chunk documents and chunk settings cannot be changed

- **Parents:** ["defra.chunk.protect"]
- **Scenarios:** ["chunk::protect_chunk_documents::chunk_documents_and_settings_are_read_only"]

For a chunk document of an existing article, updating it or deleting it fails with `Article__body_chunk holds the chunks of Article.body and is written only by writes to Article`, and truncating `Article__body_chunk` fails with `Article__body_chunk holds the chunks of Article.body and is changed only through Article`. The GraphQL mutation `add_Article__body_chunk` fails with `Article__body_chunk holds the chunks of Article.body and is written only by writes to Article`. Patching `/Article/ChunkedFields/0/MaxChars` fails with `invalid patch: collection chunk settings cannot be mutated. Collection: Article`. After all of these the chunks, sorted by hash, are exactly as they were.

# `defra.chunk.write`: Writing a chunked field

- **Parents:** ["defra.chunk"]

Every write to an `Article` writes, replaces or removes its chunks in the same transaction, and `Article__body_chunk` shows exactly the chunks of the current text: a chunk the new text no longer uses is deleted, so storage follows the size of the text, not the number of edits.

A chunk's `sourceCID` is the CID of the `body` commit that set the text it was first cut from. A chunk's `_docID` is made from its chunk collection, its embedding generation, its article's docID, its `sourceCID` and its text, never from its vector, so every node that holds that commit gives the chunk the same `_docID` whatever its model answers, and a switch to a new embedding generation gives each replacement chunk a new `_docID` (`defra.chunk.embed.switch`). Two chunks are the exception. A chunk of an encrypted text: another node can't read its fields, so its `_docID` comes from its first block, vector included. And a chunk of a protected parent: its writer signs it, so two writers of equal text each produce a chunk document under their own first block's `_docID`. A chunk the next text still uses keeps its document, so it keeps that `sourceCID`. While the `body` history has one head, a new chunk names that head. When edits made apart leave several heads, every chunk moves to the winning one: the head with the highest priority, then the winning text, then the largest CID. So every node that holds the same `body` history holds the same chunk documents, and a text written again is a new commit, so its chunks never take the `_docID` of a deleted one. Chunks of an embedded chunk collection and chunks of an encrypted text don't move, since a merge can't make them.

# `defra.chunk.write.graphql`: GraphQL create, update and delete keep the chunks exact

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_graphql::graphql_create_update_and_delete_keep_chunks_exact"]

Creating an `Article` with a six-paragraph body gives exactly six chunks, one per paragraph. Updating the body to four paragraphs gives exactly the four chunks of the new text. Deleting the article leaves `Article__body_chunk` empty.

# `defra.chunk.write.transaction`: An explicit transaction writes chunks when it commits

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_transaction::an_explicit_transaction_writes_chunks_on_commit", "chunk::write_transaction::an_explicit_transaction_replaces_and_deletes_chunks_on_commit", "chunk::write_transaction::a_discarded_transaction_leaves_the_chunks_as_they_were", "chunk::write_transaction::a_transaction_that_changes_a_text_and_back_commits_its_chunks"]

An `add_Article` with a five-paragraph body inside an explicit transaction leaves `Article__body_chunk` empty outside it. After the transaction commits, `Article__body_chunk` holds exactly the five chunks of the text. An update of an existing article to two paragraphs inside a transaction shows the two new chunks inside it and the old four outside it until it commits, and then only the two. A delete inside a transaction shows no chunks inside it and the two outside it until it commits, and then none. An update and a delete in transactions that are discarded leave the original chunks, with the same hashes. A transaction that updates the body to two paragraphs and back to the original four commits, and shows exactly the four chunks of the original text inside it and after it.

# `defra.chunk.write.graphql_batch`: GraphQL batch writes and upserts keep every parent's chunks exact

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_graphql_batch::graphql_batch_writes_keep_each_parents_chunks_exact"]

An `add_Article` with two articles of three and two paragraphs gives the chunks of both texts. An `update_Article` with an empty filter that sets both bodies to the same two paragraphs gives each parent its own two chunks. A `delete_Article` by filter leaves only the other parent's chunks. An `upsert_Article` that finds an article replaces its chunks, and one that finds none creates an article with its chunks. A `delete_Article` with an empty filter leaves `Article__body_chunk` empty.

# `defra.chunk.write.document_api`: The document API keeps the chunks exact

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_document_api::document_api_writes_keep_chunks_exact"]

Adding an `Article` with a five-paragraph body through the document API gives exactly its five chunks. Updating its body to three paragraphs gives exactly the three chunks of the new text. Deleting the document leaves `Article__body_chunk` empty.

# `defra.chunk.write.document_api_batch`: Document API batch writes and saves keep every parent's chunks exact

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_document_api_batch::document_api_batch_writes_keep_each_parents_chunks_exact", "chunk::write_document_api_batch::a_document_api_save_keeps_chunks_exact"]

Adding two articles in one document API call gives the chunks of both texts. An update by filter of one replaces only its chunks, and a delete by filter of each removes only its chunks, until `Article__body_chunk` is empty. A save without a docID creates an article with its chunks, and a save with that docID replaces them. The CLI has no save command, so the save is not checked there.

# `defra.chunk.write.encrypted`: An encrypted text gives encrypted chunks

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_encrypted::an_encrypted_field_gives_encrypted_chunks", "chunk::write_encrypted::an_encrypted_document_gives_encrypted_chunks"]

An article added with `body` encrypted, or with the whole document encrypted, has a chunk whose `text` reads in the clear and whose stored `text` delta in `_commits` is not the plain encoding of the text. After an update of the body without encryption options, the new chunk's stored `text` is still encrypted.

# `defra.chunk.write.events`: A parent write publishes its chunks

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_events::a_parent_create_publishes_its_chunks"]

A GraphQL subscription on `Article__body_chunk { text }` gets one event for each of the three chunks of a new three-paragraph article. The CLI has no subscription stream, so this is not checked there.

# `defra.chunk.write.cleanup`: An edit deletes the chunks its text no longer uses

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_cleanup::an_edit_deletes_the_chunks_it_no_longer_uses", "chunk::write_cleanup::a_null_text_deletes_every_chunk"]

An article with a three-paragraph body about `rivers` has three chunk documents with one `sourceCID`. Updating the body to its first paragraph followed by two paragraphs about `mountains` keeps the first paragraph's chunk with its `_docID` and `sourceCID`, deletes the other two, and makes two `mountains` chunks whose `sourceCID` is another one, shared by both. Updating the body to null then leaves no chunk document.

# `defra.chunk.write.repeated_paragraph`: A paragraph written twice is one chunk

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_repeated_paragraph::a_paragraph_written_twice_is_one_chunk"]

A chunk is named by its text, not by where the text holds it. An article whose body holds one paragraph, another paragraph, the first paragraph again and a last paragraph has three chunk documents: the repeated paragraph has one, with one `_docID`. Updating the body to drop the second copy keeps all three chunk documents with their `_docID`s.

# `defra.chunk.write.revert`: Changing a text back makes its deleted chunks again

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_revert::reverting_the_text_makes_its_chunks_again_under_a_new_source"]

A deleted document's ID can never be used again, and a revert is a new commit, so the chunks it makes again take that commit as their `sourceCID` and get new `_docID`s. An article with a five-paragraph body has five chunk documents. Updating the body to three other paragraphs leaves those three chunk documents, with `_docID`s and a `sourceCID` none of the first five had. Updating it back to the first body shows five chunk documents with the original `hash` and `text`, new `_docID`s and a new `sourceCID`. Changing it away and back once more gives new `_docID`s and a new `sourceCID` again.

# `defra.chunk.write.locality`: Editing one paragraph changes one chunk

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_edit_locality::editing_one_paragraph_changes_one_chunk"]

With `@chunk(maxChars: 160)` and a 40-paragraph body, changing one word in paragraph 20 replaces the one chunk document that holds paragraph 20 with a new one, and every other chunk document keeps its `_docID`.

# `defra.chunk.write.signed`: A node that signs its blocks keeps the chunks exact

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_signed::a_signing_node_keeps_the_chunks_of_the_first_update", "chunk::write_signed::a_signing_node_keeps_the_chunks_of_an_array_create", "chunk::write_signed::a_signing_node_keeps_the_chunks_of_an_upsert_create"]

On a node that signs its blocks, creating an `Article` with a six-paragraph body gives a signed `body` block. Updating the body to four paragraphs then leaves exactly the four chunks of the new text, and the `text` block of a chunk of this unprotected parent is not signed, so every node that holds the same `body` history gives each chunk the same `_docID`. The same update leaves exactly the new chunks for each article of a two-article `add_Article` and for an article an `upsert_Article` created.

# `defra.chunk.write.concurrent`: Concurrent writes leave the chunks of the winning text

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_concurrent::concurrent_updates_leave_the_chunks_of_the_winning_text", "chunk::write_concurrent::concurrent_updates_and_a_delete_leave_no_stray_chunk"]

After eight updates of one article run at the same time, `body` is the text of one of them, and `Article__body_chunk` holds exactly the paragraphs of that text, each with its blank line except the last. After six such updates and a delete run at the same time, either the article and all its chunks are gone, or the state is that of one winning update. The text the article started with never remains.

# `defra.chunk.write.restart`: The chunks read back the same after a restart

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_restart::chunks_read_back_after_the_node_restarts"]

On a node that stores its data on disk, an article with a five-paragraph body shows the same five chunk hashes after the node restarts. An update to three paragraphs then shows exactly the three new chunks, and still after another restart. After the article is deleted and the node restarts, `Article__body_chunk` is empty.

# `defra.chunk.write.empty_text`: An empty text has no chunks, and whitespace is one chunk

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_empty_text::an_empty_body_has_no_chunks_and_whitespace_is_one_chunk"]

An article added with an empty body has no chunks. Updating the body to two paragraphs gives their two chunks, and updating it to an empty string again leaves `Article__body_chunk` empty. A body of only spaces and blank lines is one chunk whose `text` is exactly that whitespace, since the chunks cover the whole text. Updating it back to the two paragraphs shows their two chunks.

# `defra.chunk.write.null_text`: A null text has no chunks until it is set again

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_null_text::a_null_body_hides_the_chunks_until_the_text_is_back"]

An article added without a body has no chunks. Once its body is three paragraphs it has their three chunks. An update that sets `body` to null reads back a null `body` and leaves `Article__body_chunk` empty. Setting the same three paragraphs again shows the same three chunk hashes.

# `defra.chunk.write.repeated_paragraphs`: A repeated paragraph has one chunk document

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_repeated_paragraphs::a_repeated_paragraph_has_one_chunk"]

A body that has one paragraph twice and then another paragraph gives two chunk documents: one for the repeated paragraph with its blank line, and one for the last. Updating the body to repeat that paragraph four times keeps the same two chunk documents, with the same `_docID`s.

# `defra.chunk.write.overlap`: With an overlap, a chunk repeats the sentence before it

- **Parents:** ["defra.chunk.write"]
- **Scenarios:** ["chunk::write_overlap::a_chunk_repeats_the_last_sentence_of_the_one_before"]

With `@chunk(maxChars: 160, overlap: 1)` and a body of three paragraphs of two sentences, each too long to share a chunk, the first chunk is the first paragraph with its blank line. Each later chunk starts with the last sentence of the paragraph before it, with that paragraph's blank line, and then holds its own paragraph.

# `defra.chunk.purge`: Removing a parent removes its chunks

- **Parents:** ["defra.chunk"]

Chunks live only as long as the parent that has them.

# `defra.chunk.purge.truncate`: Truncating the parent empties its chunks

- **Parents:** ["defra.chunk.purge"]
- **Scenarios:** ["chunk::purge_truncate::truncating_the_parent_empties_its_chunks", "chunk::purge_truncate::a_filtered_truncate_empties_only_the_matching_parents_chunks"]

After truncating `Article`, `Article__body_chunk` is empty. A truncate filtered on one article's title leaves only the other article's chunks.

# `defra.chunk.purge.docs`: Purging a parent removes its chunks

- **Parents:** ["defra.chunk.purge"]
- **Scenarios:** ["chunk::purge_docs::purging_a_parent_removes_only_its_chunks"]

Purging one of two articles by docID purges one document and leaves only the other article's chunks.

# `defra.chunk.replicate`: Chunks replicate with the parent

- **Parents:** ["defra.chunk"]

A peer gets the same chunk documents as the node that wrote them.

# `defra.chunk.replicate.chunks`: A peer has the same chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_chunks::a_peer_has_the_same_chunk_documents"]

With `Article` and `Article__body_chunk` replicated from one node to another, an article created on the first shows the same chunk hashes on the second. After an update to a shorter text, the second node shows exactly the new chunks.

# `defra.chunk.replicate.delete`: A parent delete replicates with its chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_delete::a_parent_delete_replicates_with_its_chunks", "chunk::replicate_delete::a_merged_delete_removes_the_chunks_a_peer_made_itself"]

After an article and its chunks reach the second node, deleting the article on the first leaves the second with no `Article` and an empty `Article__body_chunk`. When two unconnected nodes add the same article and the first deletes it, the second, once connected, syncs the article and is left with no chunk documents, though no chunk delete reached it. A peer drops a chunk create that arrives after its article's delete, so no chunk outlives its article there.

# `defra.chunk.replicate.saturated`: A parent delete reaches a peer whose pending map is full

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_saturated::a_parent_delete_reaches_a_peer_whose_pending_map_is_full"]

The second node admits what it is sent with a pending-DAG map of 4 entries, one per sending peer. After an article with eight chunks reaches it, the article is deleted on the first node. A chunk's delete that arrives before its parent's waits for it and holds the sender's one entry while it waits, so the parent's delete and the other chunks' deletes wait on their durable records. Each waiting chunk gives the entry up after its retries, and the next record takes it at once: within 150 seconds of the delete the second node shows no `Article` and an empty `Article__body_chunk`.

# `defra.chunk.replicate.parent_only`: A replicator of the parent ships its chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_parent_only::a_replicator_of_the_parent_ships_its_chunks"]

A replicator set up for `Article` alone gives the second node exactly the same chunks. The CLI sets the replicator with `--collection Article`.

# `defra.chunk.replicate.subscription`: A collection subscription to the parent carries its chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_subscription::a_subscription_to_the_parent_carries_its_chunks", "chunk::replicate_subscription::removing_the_parent_subscription_stops_its_chunks"]

A node subscribed to `Article` alone receives the chunks of an article created on its peer, so both show the same chunk hashes. With the chunks embedded, which the node's merge of the parent never makes, they arrive with the vectors the peer's model gave them. After it removes the `Article` subscription, its peer sees it leave the `Article` topic and the chunk topic; when the peer then edits the article, the new chunks do not arrive, and its chunks still show the first text. Every peer that listens on a collection's topic listens on its `@chunk` topic too, so the chunk's head reaches it and it pulls the missing blocks.

# `defra.chunk.replicate.concurrent`: Peers that edit apart end with the chunks of the merged text

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_concurrent::peers_that_edit_apart_end_with_the_chunks_of_the_merged_text", "chunk::replicate_concurrent::a_peer_that_merges_a_newer_text_builds_its_chunks"]

Two unconnected nodes add the same article. One updates its body to three paragraphs about `north`, the other to three about `south`. After they connect and each syncs the article from the other, both show the `south` body and exactly its chunks. A node that syncs a newer body it has no chunks for shows that body and exactly its chunks.

A merge makes the chunks it lacks only when the chunk collection has no embedding and the text is not encrypted: only the node that wrote a chunk asks the model for its vector, and an encrypted chunk takes a key of its own on each node, so those come from the writer with the article. A merge deletes the chunks the merged text no longer uses, vectors or not. It leaves the chunks of an encrypted text as they are, since it can't read that text: they go when the writer's own deletes arrive or the article is deleted.

# `defra.chunk.replicate.cleanup`: A peer deletes and makes again the chunks the writer does

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_cleanup::a_replicated_peer_follows_an_edit_and_its_revert", "chunk::replicate_cleanup::peers_that_edit_apart_and_revert_hold_the_same_chunks", "chunk::replicate_cleanup::a_null_text_deletes_a_peers_chunks"]

With `Article` replicated from one node to another, an article with a three-paragraph body about `rivers` shows the same chunk documents on both. After an update to two paragraphs about `mountains` on the first node, both show exactly the `mountains` chunks under the same `_docID`s. After an update back to `rivers`, both show the `rivers` chunks under the same new `_docID`s and `sourceCID`, none the same as that chunk's first. A peer's delete of a chunk merges once its parent's text here no longer uses it, and waits while it does.

Two unconnected nodes add the same two-paragraph article and show the same chunk documents. One updates it to three paragraphs about `north`, the other to three about `south`. After each syncs the article from the other, both show the `south` chunks under the same `_docID`s. When the first node then changes the body back to the starting text and the second syncs it, both show the starting chunks under the same new `_docID`s and `sourceCID`, none the same as that chunk's first.

When the first of two unconnected nodes sets the body of an article both hold to null, the second, once connected, syncs the article and is left with no chunk documents.

# `defra.chunk.replicate.same_ids`: Peers hold the same chunk documents

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_same_ids::chunks_that_arrive_before_their_article_get_the_writers_ids", "chunk::replicate_same_ids::peers_that_edit_at_once_hold_the_same_chunk_ids"]

With only `Article__body_chunk` replicated from one node to another, the second node gets the chunks of a three-paragraph article and of an edit of it before the article itself. Once it syncs the article, it lists the same chunk `_docID`s as the first node, and still does after the first node changes the body back and the second syncs it again. Two unconnected nodes add the same article and each updates its body to a text of its own, one keeping the first paragraph. After they connect and each syncs the article from the other, both show the winning body and list the same chunk `_docID`s.

# `defra.chunk.replicate.late_node`: A node that merges edits made apart after the others holds the same chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_late_node::a_node_that_joins_after_a_merge_holds_the_same_chunks", "chunk::replicate_late_node::a_node_that_gets_the_winners_chunks_before_each_edit_holds_the_same_chunks", "chunk::replicate_late_node::a_node_that_gets_the_winners_chunks_around_the_winning_edit_ends_with_the_same_chunks"]

Two unconnected nodes add the same article, a heading and three paragraphs, and each updates one paragraph of its own. After they connect and each syncs the article from the other, both show the winning body and list the same chunk `_docID`s. A third node that both then replicate to shows the same body and the same four chunk `_docID`s.

A third node that added the same article first gets the chunk documents of the node that merged both edits before either edit, then the winning edit alone, then the other edit. After the winning edit, and again after the other, it shows the winning body and the same four chunk `_docID`s as the merging node, none missing. When a node holds two documents of one chunk that both name a commit it has merged, it keeps the one that names the winning commit, since a later merge may need that document and a deleted chunk ID is never made again.

A third node that added the same article first gets two of the merging node's four chunk documents, then the winning edit alone, then the other two chunk documents, then the other edit. After the winning edit it shows the two it already had. It shows the other two as the node that wrote the winning edit shows them, and still does when the last two chunk documents arrive. After the other edit it shows the same four chunk `_docID`s as the merging node.

# `defra.chunk.replicate.turns`: A chunk whose blocks merge in turns keeps its writer's docID

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_turns::a_chunk_whose_delete_merges_in_turns_keeps_the_writers_id"]

A node takes at most `--max-merge-depth` blocks of one document's history at once and merges a longer history in turns. A chunk's `_docID` is the same either way. A second node started with `--max-merge-depth 1` gets, through a replicator of the chunk collection, the chunks of a two-paragraph article and of an edit of it that replaces both paragraphs, so each replaced chunk arrives as its delete with its first block behind it. When that node adds the same article itself, it shows the two chunks under the `_docID`s the first node gave them. When it then syncs the article, it shows the edit's two chunks under the first node's `_docID`s.

# `defra.chunk.replicate.text_crdt`: A Text CRDT field keeps chunks for its merged text

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::write_text_crdt::concurrent_text_edits_rebuild_the_merged_chunks"]

Two nodes add the same `Note` with `body: String @chunk @crdt(type: text)`, edit different parts of its text apart, and replicate. Both nodes end with the merged text and one `Note__body_chunk` with the same `_docID` and text. A later edit replicates with its new chunk, and deleting the note removes the note and its chunks on both nodes.

# `defra.chunk.replicate.signed`: Signing peers that write the same unprotected text show each chunk once

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_signed::signing_peers_that_write_the_same_text_show_each_chunk_once"]

Two nodes that sign their blocks share an unprotected article. While disconnected, both update its body to the same three paragraphs. After they reconnect and the second syncs the article and the first node's chunk documents, the second shows the body and exactly its three chunks, each once. The chunks of an unprotected parent are unsigned, so equal text has one DocID. The chunks of a protected parent are signed, so two different writers who sign equal text each produce a chunk document, one per signer.

# `defra.chunk.replicate.protected`: A peer's chunk of a protected parent merges only from a signer who may update the parent

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_protected::a_peer_chunk_merges_only_from_a_signer_who_may_update_the_parent", "chunk::replicate_protected::an_encrypted_peer_chunk_merges_only_from_a_signer_who_may_update_the_parent", "chunk::replicate_protected::a_chunk_waits_for_its_parent_to_commit", "chunk::replicate_protected::an_encrypted_protected_chunk_merges_after_its_parent", "db::merge::chunk_protected_vector::a_vector_only_peer_update_needs_the_parent_update_permission", "db::merge::chunk_protected_vector::an_unsigned_peer_vector_update_is_refused", "db::merge::chunk_protected_vector::a_later_update_is_judged_when_the_provider_cannot_join_the_transaction", "db::merge::chunk_protected_vector::a_signer_that_is_the_articles_owner_needs_no_grant", "db::merge::chunk_protected_vector::a_later_update_does_not_pass_when_the_block_naming_its_parent_is_gone"]
- **Scope:** "the database tests cover what no client writes: a later update of a chunk from a chosen signer"

A chunk of a parent under a policy is an update of that parent. The writer signs the chunks of a protected parent, and a peer builds none of them itself: they come from the writer, and a document sync of the parent sends them with it. A merge stores a peer's new chunk of a protected parent only once the parent has arrived (until then it is skipped with `the chunk's parent has not arrived` and merged again when the parent arrives), and only when the chunk's signer may update the parent there; otherwise the chunk is refused for good with `chunk rejected: its signer may not update its parent: signer <did> lacks update permission on protected document <parent docID>`, or `signer unsigned lacks ...` for an unsigned chunk. The same check runs on every later update of a chunk, including the vector-only updates that carry a chunk's embedding, not only on the chunk's first block: a later update from a signer who may not update the parent is refused for good with the same message and changes nothing, while one from a signer who may update the parent is merged. That holds whichever provider the receiver runs: a provider that cannot join the merge's transaction judges the later block before it, as it judges a chunk's first block. The node that saved the text computes a chunk's vector and signs that later update with its own background identity, not with the identity of the request that wrote the text, so the receiver takes the vectors of an article it protects only when the node that computed them may update the article there: where that signer is the article's owner no grant is needed, and where it is not, the peer keeps the chunks without vectors, its passage search returns none of them and holds no commit of the vector updates, until a grant is added (`defra.chunk.embed.deferred.access_peer`). A node started with signing disabled is an intentional exception: its protected chunks are unsigned and peers refuse them because they name no signer who may update the parent. Protected chunk replication requires signing to be enabled. An encrypted chunk needs its parent first, because the KMS authorizes its decryption key through the parent; once the parent is present, the chunk's decrypted source ID resolves the parent and the signer check is the same. Alice's article on `db0`, synced to `db1`, shows Alice the same chunks there when `db1`'s host has opted the collection into genesis read access, so `db1` registers Alice as the replicated document's owner (`defra.acp.local_incoming_genesis`); a replica of a collection nobody opted in is public on the peer, and no identity there manages its relationships. When Bob, whom only `db1` lets update the article, rewrites it there and `db0` syncs the article and Bob's chunk documents, `db0` keeps Alice's text and chunks and holds no `_commits` of Bob's chunks.

When a receiver syncs a protected article's chunks first, it can hold their blocks without showing them to queries. Staging the same signed article in a local transaction and then discarding it leaves the article and chunks absent from queries outside the transaction. Syncing the article from its author then exposes the author's exact article and chunk commits without another chunk-only sync.

# `defra.chunk.replicate.encrypted`: Encrypting peers that write the same text show each chunk once

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_encrypted::encrypting_peers_that_write_the_same_text_show_each_chunk_once"]

Two nodes with KMS share an article whose `body` is encrypted. While disconnected, both update its body to the same three paragraphs, so each encrypts that text's chunks with a key of its own and holds them as documents of its own. After they reconnect and the second syncs the article and the first node's chunk documents, the second holds two documents for each chunk and shows the body and exactly its three chunks, each once: of the documents with one chunk's hash that the reader can decrypt, the reader is shown only the one with the smallest docID. A direct `docID` lookup of any other stored copy returns no document. Because an unreadable copy is ignored, two readers with different keys can be shown different docIDs for the same chunk, and a reader's shown docID can change when a smaller readable copy arrives.

# `defra.chunk.replicate.doc_sync`: A document sync brings the parent's chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_doc_sync::a_document_sync_brings_the_parents_chunks", "chunk::replicate_doc_sync::an_article_with_more_chunks_than_the_request_limit_syncs"]

A second node that syncs one article by its docID from the first gets the article and exactly its chunks in `Article__body_chunk`. The reply names the chunks only when the chunk collection has an embedding or the text is encrypted, since the second node's merge makes the others itself. A paged request is bounded by its requested document IDs and serves those followers on subsequent pages. An unpaged request counts the requested documents and their followers once each. If their combined count exceeds the limit, it is refused with `DocSyncRequest with its documents' chunks exceeds the limit of <limit> doc IDs`. If listing a requested document's followers fails, the request fails and the reply carries the error `document sync failed` with no results.

# `defra.chunk.replicate.doc_sync_many`: A document sync pages an article's many chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_doc_sync_many::a_document_sync_pages_an_article_with_many_chunks"]

A second node that syncs an encrypted article with 33 chunks against a 16-document reply limit receives the article and every chunk within 30 seconds, including the source document at the end of the follower list. `two_stream_doc_sync_pages_followers_at_the_wire_limit` verifies that the requester accepts every page and sees each document once when the configured limit exceeds the wire limit.

# `defra.chunk.replicate.filtered`: A filtered replicator ships a matching parent's chunks

- **Parents:** ["defra.chunk.replicate"]
- **Scenarios:** ["chunk::replicate_filtered::a_filtered_replicator_ships_the_matching_parents_chunks", "chunk::replicate_filtered::a_filtered_replicator_replays_the_matching_parents_chunks", "chunk::replicate_filtered::a_filtered_replicator_ships_the_new_chunks_of_an_edited_matching_parent", "chunk::replicate_filtered::a_matching_parent_delete_removes_its_chunks_on_the_filtered_peer", "chunk::replicate_filtered::an_unmatched_parent_edit_and_delete_send_nothing", "chunk::replicate_filtered::an_explicit_transaction_ships_the_chunks_of_a_matching_parent", "chunk::replicate_filtered::an_explicit_transaction_edit_and_delete_reach_the_filtered_peer"]

With `type Article { kind: String @immutable body: String @chunk(maxChars: 64) }` and a replicator for `Article` with the filter `{kind: {_eq: "public"}}`, the second node gets the public article and exactly its chunks, and neither the secret article nor its chunks. It holds whether the articles are written after the replicator is added or before, when adding it replays them, and for writes in an explicit transaction. After an edit the second node shows exactly the new text's chunks, and after a delete it shows no article and no chunks. Editing and deleting a secret article sends nothing: once a later public article arrives, the second node shows only it and its chunks. The CLI sets the filter with `--filter`. Go has no filtered replicators, so a Go node reports these scenarios as unsupported.

# `defra.chunk.replicate.filtered.negative`: A negative filter decides a chunk by its parent

- **Parents:** ["defra.chunk.replicate.filtered"]
- **Scenarios:** ["chunk::replicate_filtered::negative::a_negative_filter_ships_only_the_chunks_of_the_parents_it_matches", "chunk::replicate_filtered::negative::a_negative_filter_replays_only_the_chunks_of_the_parents_it_matches", "chunk::replicate_filtered::negative::a_negative_filter_retries_only_the_chunks_of_the_parents_it_matches"]

A chunk has none of its parent's fields, so on its own document no chunk passes the filter `{kind: {_ne: "secret"}}`. With `type Article { kind: String @immutable body: String @chunk(maxChars: 64) body_v: [Float32!] @embedding(fields: ["body"], ...) }` the second node still gets exactly the public articles' chunks, each with the vector the first node's model made, sent as a later update of the chunk and decided by the same filter on its parent, and none of the secret article's chunks or vectors; only the first node asks the model. A node never makes an embedded chunk from a merged text, so these are the chunks the first node sent. It holds when the articles are written after the replicator is added, when adding it replays them, and when the second node was offline and the first restarted, so only its stored retries send the pushes once the second node is back.

# `defra.chunk.replicate.filtered.chunk_filter`: A replicator filter on a chunk collection is refused

- **Parents:** ["defra.chunk.replicate.filtered"]
- **Scenarios:** ["chunk::replicate_filtered::a_replicator_filter_on_a_chunk_collection_is_refused"]

Adding a replicator for `Article__body_chunk` with a filter fails with `a replicator filter can't name chunk collection 'Article__body_chunk': filter its parent 'Article', whose filter decides its chunks`. The parent's filter is the only one that decides a chunk.

# `defra.chunk.replicate.filtered.relay`: A filtered peer gets no relayed chunks

- **Parents:** ["defra.chunk.replicate.filtered"]
- **Scenarios:** ["chunk::replicate_filtered::relay::a_filtered_peer_gets_no_relayed_chunks", "chunk::replicate_filtered::relay::a_restarted_relay_still_forwards_no_chunks"]

`db0` replicates `Article` to `db1` with no filter, and `db1` replicates it to `db2` with the filter `{kind: {_eq: "public"}}`. A secret article written on `db0` reaches `db1` with its chunks, and `db2` gets neither the article nor its chunks: `db1` forwards what it merged without the article's document at hand, so the filter can't decide it and nothing goes. A public article written on `db1` afterwards reaches `db2` with exactly its chunks. The same holds after `db1` restarts and loads its replicators from disk. It holds on every transport, pinc included.

# `defra.chunk.replicate.filtered.remove`: Removing a filtered parent from a replicator removes its chunks

- **Parents:** ["defra.chunk.replicate.filtered"]
- **Scenarios:** ["chunk::replicate_filtered::remove::removing_the_parent_by_name_removes_its_chunks", "chunk::replicate_filtered::remove::removing_the_parent_by_id_removes_its_chunks"]

`db0` replicates `Article` and `type Note { kind: String @immutable text: String }` to `db1` with the filter `{kind: {_eq: "public"}}`. Removing `Article` from that replicator, by name or by its collection ID, removes `Article__body_chunk` from it too. A public article written afterwards sends neither the article nor its chunks to `db1`, while a public note still arrives. After `db0` restarts, its stored replicator still has no `Article` and no `Article__body_chunk`, so a public article written then sends nothing either. It holds on every transport, pinc included.

# `defra.chunk.backup`: Backups and chunks

- **Parents:** ["defra.chunk"]

A block backup (`defra.backup.car`) holds a collection's chunk collection along with it, with the chunks' vectors, as blocks like any other document's.

# `defra.chunk.backup.export`: A backup brings the chunk collection along

- **Parents:** ["defra.chunk.backup"]
- **Scenarios:** ["chunk::backup_export::a_backup_of_an_article_brings_its_chunk_collection"]

Exporting only `Article`, which has a `@chunk` field, gives a backup that also holds `Article__body_chunk` with every chunk document: an article cut into five chunks gives one `Article` document and five `Article__body_chunk` documents.

# `defra.chunk.access`: Access to chunks follows the parent

- **Parents:** ["defra.chunk"]

Under a local policy a chunk is shown to the actors who can read its parent.

# `defra.chunk.access.parent`: Only readers of the parent see its chunks

- **Parents:** ["defra.chunk.access"]
- **Scenarios:** ["chunk::access_parent::chunks_follow_their_parents_access"]

An article created by Alice under a policy shows its chunks to Alice: `Article__body_chunk` lists them, each `source { title }` is the article's, and `_commits` of a chunk, `COUNT`, a read at a commit `cid`, `_documentArrivals`, `_version` and `@explain` all see them. For Bob, who has no relation to the article, and for a request with no identity, `Article__body_chunk` is empty, `_commits` of the chunk is empty, `COUNT` is 0, the read at the commit is empty, `_documentArrivals` has no entries and `_version` is empty. The `@explain(type: execute)` plan for Bob contains a `permissionFilterNode`.

# `defra.chunk.access.grant`: A grant and a delete on the parent carry over to its chunks

- **Parents:** ["defra.chunk.access"]
- **Scenarios:** ["chunk::access_grant::a_reader_of_the_parent_sees_its_chunks_until_it_is_deleted"]

After Alice adds the `reader` relation on her article for Bob, Bob sees the same chunks as Alice and their `_commits`. After Alice deletes the article, she sees no chunks and `_commits` of a chunk is empty.

# `defra.chunk.access.writes`: Only a writer of the parent changes its chunks

- **Parents:** ["defra.chunk.access"]
- **Scenarios:** ["chunk::access_writes::only_a_writer_of_the_parent_changes_its_chunks"]

An update or a delete of Alice's article by Bob, who has no relation to it, or an update without an identity, fails with `document not found or not authorized to access`, and Alice still sees the original chunks. After Alice adds the `writer` relation for Bob, Bob's update to three paragraphs gives exactly the three new chunks, which Alice and Bob see and a request with no identity does not. After Alice deletes that relation, Bob's update and delete fail with the same error, Alice still sees the three chunks and Bob sees none. Alice's delete then leaves her no chunks.

# `defra.chunk.access.public`: Anyone changes the chunks of a public parent

- **Parents:** ["defra.chunk.access"]
- **Scenarios:** ["chunk::access_writes::anyone_changes_the_chunks_of_a_public_parent"]

In a collection with a policy, an article added without an identity is public: a request with no identity and Bob both see its chunks. Bob's update to three paragraphs gives exactly the three new chunks for both, and a delete with no identity leaves no chunks for them. Alice still sees exactly the chunks of her own article.
# `defra.chunk.access.events`: Only readers of the parent get its chunk events

- **Parents:** ["defra.chunk.access"]
- **Scenarios:** ["chunk::access_events::chunk_events_reach_only_readers_of_the_parent"]

Alice, Bob and a request with no identity each subscribe to `Article__body_chunk { text }` before Alice adds an article with five paragraphs under a policy, and Bob then adds his own two-paragraph article. Alice's subscription gets exactly the five chunks of her text. Bob's gets exactly the two chunks of his own text and none of Alice's. The subscription with no identity gets no events. The CLI has no subscription stream, so this is not checked there.

# `defra.chunk.access.p2p`: A peer gets a chunk's blocks only when its node can read the parent

- **Parents:** ["defra.chunk.access"]
- **Scenarios:** ["chunk::access_p2p::a_peer_gets_chunk_blocks_only_for_parents_its_node_can_read"]

Two connected nodes have `Article` under a policy. On the first, identity 3 adds a three-paragraph article, and identity 2 adds a two-paragraph article and adds the `reader` relation on it for the second node's identity. After the second node syncs identity 2's article, identity 2 reads that article and exactly its two chunks there. After the second node also syncs identity 3's article by its docID and one of its chunks by the chunk's docID, the first node records that it filtered blocks from those responses. The second node holds none of the `text` blocks of identity 3's chunks: verifying each of them there fails with `ipld: could not find`.

# `defra.chunk.access.verify`: Block verify of a protected parent's chunk answers as the parent's

- **Parents:** ["defra.chunk.access"]
- **Scenarios:** ["chunk::access_verify::block_verify_of_a_protected_chunk_answers_as_its_parent"]

On a node that signs its blocks, Alice adds an article with five paragraphs under a policy. Verifying the article's signed head against Alice's key succeeds for Alice and fails with `missing permission` for Bob and for a request with no identity. Alice's node signs the chunks of her protected article, so verifying a chunk's head block or its `text` block answers the same: it succeeds for Alice and fails with `missing permission` for Bob and for a request with no identity. A chunk delete block is signed and follows the parent's policy too, but `_commits` does not expose chunk history after the parent is deleted; that path is covered by the database unit test. Only the in-process client signs with Alice's identity, so this is checked there.

# `defra.chunk.filter.indexed_parent`: A parent field filter lists its chunks with or without an index

- **Parents:** ["defra.chunk"]
- **Scenarios:** ["chunk::relation_filter::a_chunk_listing_filters_on_an_indexed_parent_field", "chunk::relation_filter::a_chunk_listing_filters_on_an_unindexed_parent_field", "chunk::relation_filter::a_chunk_listing_filters_on_a_unique_parent_field"]

`Doc__text_chunk(filter: {source: {key: {_eq: "a"}}})` returns only the matching parent's chunks without an error, whether the parent field is indexed, unique-indexed or unindexed. A parent with multiple chunks returns every matching chunk, and unrelated parents contribute no chunks.

# `defra.chunk.embed`: Embedding chunks

- **Parents:** ["defra.chunk"]

An `@embedding` of a `@chunk` field gives every chunk its own vector, made from the chunk's own text after the write commits. A write never waits for the model: its chunks commit without vectors, and the node that wrote them asks the model in the background and writes each vector as an update of its chunk (`defra.chunk.embed.deferred`). An embedding of a field that is not chunked still makes its vector before the write's transaction.

# `defra.chunk.embed.declare`: The embedding lives on the chunks

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_declare::the_embedding_moves_from_the_parent_to_its_chunks"]

With `body: String @chunk` and `body_v: [Float32!] @embedding(fields: ["body"], ...) @index(vector: {dimensions: 3})` on `Article`, the field `body_v`, its embedding and its vector index belong to `Article__body_chunk`, embedding the chunk's `text`. `Article__body_chunk { body_v }` returns `[]` before any document is added. `Article` has no `body_v`, so `Article { body_v }` fails with `Cannot query field "body_v" on type "Article"`; a similarity search over passages queries `Article__body_chunk`, and `SIMILARITY(body_v: ...)` on `Article` ranks articles by their chunks (`defra.chunk.rank`).

# `defra.chunk.embed.declare_only_field`: The embedding embeds the chunked field alone

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_declare::an_embedding_of_a_chunked_field_and_another_is_refused", "chunk::embed_declare::a_template_embedding_of_a_chunked_field_is_refused"]

Adding `Article` with `body_v: [Float32!] @embedding(fields: ["title", "body"], ...)` over the chunked `body` fails with `@embedding over a @chunk field must embed only that field. Field: Article.body_v`. An embedding whose `template` reads the chunked field, like `{{ .body }}`, fails the same way.

# `defra.chunk.embed.patch`: A patch cannot move or drop a chunk embedding

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_patch::a_patch_cannot_move_or_change_a_chunk_embedding"]

Retargeting the `FieldName` of `/Article__body_chunk/VectorEmbeddings/0`, or removing it, fails with `a generated chunk collection's embeddings cannot be mutated. Collection: Article__body_chunk`. Adding to `/Article/VectorEmbeddings` an embedding whose `Fields` name `body` fails with `an embedding over a chunked field belongs to its chunk collection. Field: Article.title`. Replacing a chunk embedding's provider, model, URL, or vector index dimensions is allowed only through a chunk embedding switch (`defra.chunk.embed.switch`).

# `defra.chunk.embed.chunks`: Each chunk is embedded on its own text

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_chunks::each_chunk_is_embedded_on_its_own_text"]

Creating an article with four paragraphs asks the model to embed each chunk's text, followed by a newline, once. Once its vectors are written, every chunk of `Article__body_chunk` holds the vector the model gave for its text. The vector is no part of the chunk's `_docID` (`defra.chunk.embed.same_id`).

# `defra.chunk.embed.same_id`: Nodes whose models give different vectors name a chunk the same

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_same_id::nodes_whose_models_differ_give_a_chunk_the_same_id"]

Two unconnected nodes hold the same `Article`, whose `@embedding` names a model but no URL, so each node embeds with the URL it was started with, and the second node's model answers every vector one higher in each dimension. Both add the same three-paragraph article. Each chunk then has the same `_docID` on both nodes, each with its own node's vector. After the nodes connect and each syncs the article from the other, both show each chunk once, under that `_docID`, with the same vector: of the two, the one whose encoded bytes are greater, here the second node's.

# `defra.chunk.embed.switch`: Switching a chunk collection's embedding replaces its chunks atomically

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_switch::switch_replaces_searchable_chunks", "chunk::embed_switch::wrong_dimensions_keep_the_old_generation", "chunk::embed_switch::model_failure_keeps_the_old_generation", "chunk::embed_switch::a_protected_source_requires_bulk_read_authority", "chunk::embed_switch::the_node_identity_can_switch_a_protected_source", "chunk::embed_switch::a_nac_bypass_holder_can_switch_a_protected_source", "chunk::embed_switch::a_nac_caller_without_bypass_dac_cannot_switch_a_protected_source", "nac::chunk_switch_race::a_bypass_holder_switches_when_the_database_manager_never_loaded_nac", "nac::chunk_switch_race::a_caller_without_bypass_dac_is_refused_once_the_committed_status_disabled_nac", "nac::chunk_switch_race::a_nac_change_that_commits_first_is_decided_again_and_refuses_the_switch", "nac::chunk_switch_race::a_revoke_that_commits_first_is_decided_again_and_refuses_the_switch"]

Patching a generated chunk collection's `VectorEmbeddings` (provider, model, or URL) and, when dimensions change, its existing vector indexes' `Dimensions` switches the collection to a new embedding generation atomically. Replacement vectors are prepared outside the transaction, validated against the new vector index dimensions, and committed together with deleting old-generation chunks, retiring old vector indexes, storing the new version with its deterministic `EmbeddingGeneration`, and writing replacement chunks that preserve `_sourceID`, `sourceCID`, `text`, and `hash`. A dimension mismatch or model failure aborts the switch without changing the active version or old chunks.

The whole switch is one transaction, so the new generation is not visible until it commits and a refusal leaves the collection entirely on the old generation: the active version, every old chunk and its vector are unchanged, and the error is reported. That makes the switch's memory the transaction's write buffer, about 50-55 KB per live chunk at 2 vector dimensions (more at a real model's dimensions: the vector is held as f64s and written into each replacement chunk's block and row), so a collection is supported up to what one transaction's buffer holds — well under regolith's 1 GiB write-record ceiling at thousands of chunks. Past it the commit is refused rather than the process dying for memory, and nothing of the switch survives. Bounding the memory with a shadow generation is #4079. For a chunk collection whose parent is under a policy, the caller must be the node identity or hold NAC `bypass-dac`. That decision reads NAC's status and the caller's grant from the switch transaction's own snapshot, and the commit validates both reads: a NAC status change or a grant or revoke that commits first fails the switch's commit and it runs again, deciding on what committed. The node identity passes; anyone else needs the `bypass-dac` grant itself, which no other node permission implies, so a `patch-collection` and `read-document` holder without it is refused. A snapshot whose NAC is not enabled answers no `bypass-dac` at all and the switch is refused there, as Go's DAC bypass is off whenever NAC is off; every other node permission read in a transaction grants while NAC is off, and `bypass-dac` is the one it may not, since it stands in for a document policy's own decision. An actor without node or `bypass-dac` authority is refused with `not authorized to perform operation. Permission: bypass-dac` before any embedding request is sent.

# `defra.chunk.embed.switch.refused`: Invalid chunk embedding switch patches are refused

- **Parents:** ["defra.chunk.embed.switch"]
- **Scenarios:** ["chunk::embed_switch_refused::a_lens_is_refused_with_a_switch", "chunk::embed_switch_refused::a_patch_cannot_set_the_embedding_generation", "chunk::embed_switch_refused::a_switched_generation_cannot_be_deactivated_by_hand", "chunk::embed_switch_refused::a_switch_is_refused_in_an_explicit_transaction"]

Supplying a lens with a chunk embedding switch, setting `EmbeddingGeneration` directly in a patch, toggling `IsActive` on a switched chunk collection by hand, or running a chunk embedding switch inside an explicit transaction are all refused and leave the active generation and chunks unchanged.

# `defra.chunk.embed.switch.replicate`: Embedding switches converge across peers including late switchers

- **Parents:** ["defra.chunk.embed.switch"]
- **Scenarios:** ["chunk::embed_switch_replicate::concurrent_switches_on_two_nodes_converge_to_one_chunk", "chunk::embed_switch_replicate::a_peer_activates_a_synced_embedding_switch_and_converges", "chunk::embed_switch_replicate::a_late_switching_peer_writes_an_old_chunk_that_is_replaced_on_arrival", "db::merge::chunk_embedding_switch::a_late_old_gen_chunk_arriving_as_two_blocks_of_one_batch_is_stored_replaced"]

When two nodes independently run the same embedding switch (even with local models returning shifted vectors), both derive the same `VersionID`, `EmbeddingGeneration`, and generation-scoped chunk `_docID`s, so replication converges to one chunk document per chunk with no duplicates. A switched collection definition block carries `embeddingGeneration`, `vectorEmbeddings`, and `vectorIndexDimensions`; a peer that syncs it via `SyncCollectionVersions` and activates it via `SetActiveCollectionVersion` replaces its local old-generation chunks atomically, releases deferred new-generation peer chunks, accepts superseded-generation deletes, and converges to the same single chunk per text. When a peer that has not yet switched writes a new plain article under the old generation, an already-switched node prepares the new embedding on the merge path outside its transaction and replaces the late old-generation chunk on arrival under the active generation; once the late peer switches, both nodes converge to the same chunk `_docID`s without duplicates. Late old-generation chunks for protected (signed) or encrypted parents are dropped on arrival rather than forged unsigned or re-encrypted without the writer's authority, and are replaced once the writer switches to the active generation. A late old-generation chunk may arrive as two blocks of one batch, the write's create and then the vector write that follows its commit, and the later block restates only the vector. The switched node judges each block against the chunk the blocks belong to, not on its own: a block whose only change is the old generation's vector is superseded and merges as a no-op, since the replacement already carries that chunk's text and vector, while a block that changes the chunk's text is replaced from the fields the chunk's earlier revisions carry. One refused block never discards a sibling's stored replacement, and delivering the batch in either order stores the replacement: the block the batch already merged as the other's ancestor reports an applied "already merged" skip, not a refusal. Querying a chunk for the text it holds, after a late peer's write arrived this way, still returns one chunk per paragraph with the active generation's vector.

# `defra.chunk.embed.edit`: An edit embeds only the chunks it changes

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_chunks::editing_one_paragraph_embeds_only_its_new_chunk"]

After an article with four paragraphs is created and its vectors are written, changing its second paragraph sends the model that one new chunk's text. Once that vector is written, the chunks are the three unchanged ones with their old vectors and the new one with its own.

# `defra.chunk.embed.transaction`: A create in an explicit transaction embeds its chunks

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_transaction::an_explicit_transaction_embeds_its_chunks"]

Creating an article inside an explicit transaction asks the model for nothing until the transaction commits. After the commit the model is asked for each chunk once, and every chunk holds its vector.

# `defra.chunk.embed.transaction_discard`: A discarded transaction leaves nothing owed

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_transaction::a_discarded_transaction_leaves_nothing_owed"]

A transaction that creates an article and is discarded leaves nothing owed: the embedding status of `Article__body_chunk` shows `pending: 0`, and the model is never asked.

# `defra.chunk.embed.transaction_statement`: A failed statement of a transaction leaves nothing owed

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_transaction::a_failed_statement_leaves_nothing_owed", "db::chunk::embed_deferred::a_failed_statement_leaves_no_note"]
- **Scope:** "the database test reads the notes in the store, which no client can see"

In an explicit transaction, one statement creates an article and a second one creates two articles of which the last breaks a unique index, so the statement fails as a whole. After the commit only the first article's chunks exist, the model is asked for each of them once, and the embedding status shows `pending: 0`.

# `defra.chunk.embed.input_limit`: A text goes to the model whole and is cut only when refused

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_input_limit::a_text_that_fits_is_sent_whole", "chunk::embed_input_limit::a_refused_text_is_cut_to_the_reported_limit_and_sent_again", "chunk::embed_input_limit::an_ollama_refusal_is_cut_to_the_reported_limit", "chunk::embed_input_limit::a_comma_grouped_refusal_limit_is_read_whole", "chunk::embed_input_limit::a_model_with_no_known_limit_is_never_cut", "chunk::embed_input_limit::a_refused_text_is_sent_again_at_most_twice", "chunk::embed_input_limit::a_fitting_text_in_a_refused_batch_is_sent_whole", "chunk::embed_input_limit::an_explicit_limit_cuts_the_text_before_it_is_sent", "chunk::embed_input_limit::an_accented_chunk_reaches_the_model_whole", "chunk::embed_input_limit::an_explicit_limit_sizes_the_default_chunks", "chunk::embed_input_limit::an_explicit_chunk_width_is_capped_by_the_model_limit"]

An `@embedding` field may carry `maxTokens`, an upper bound on what is sent to its model; `maxTokens: 0` fails with `@embedding maxTokens must be at least 1. Field: Article.body_v`. A text is sent to the embedding provider whole. With `maxTokens`, it is first cut to at most that many characters, whole characters from the start, for a document's source and for a dense search's query text on that field alike, and a `@chunk` field that the embedding reads is capped at that many characters per chunk (`@chunk(maxChars: 200)` becomes 100 under `maxTokens: 100`; a derived width below `@chunk`'s minimum of 64 is refused), so a chunk is sent whole, accented text included. Without `maxTokens` no limit narrows a chunk, and a text is sent whole and cut only if the provider refuses it.

When the provider refuses a text as too long (a 400, 413 or 422 answer, or the 500 Ollama answers, whose text names the context length, the input length or too many tokens), the text as it was sent, already cut to `maxTokens` characters or whole, is cut and sent again. The cut is the model's limit in UTF-8 bytes, between characters, since no tokenizer makes more tokens than bytes; the limit is the field's `maxTokens`, else the limit the provider reports in its model metadata (an OpenAI-compatible `GET /models/<model>`, else `GET /models` whose entry has `id`, `model` or `name` equal to the model's name, or Ollama's `POST /show` `model_info.<architecture>.context_length`; asked within 5 seconds, only after a refusal; an answer, with a limit or without one, is kept for the endpoint and not asked again, while a provider that could not be asked, by a transport error, a 408, a 429, a 5xx, a body that is not JSON or the 5 seconds running out, is asked again at the next refusal), else the number the refusal names after "maximum" or "limit". A second refusal cuts that text to half that limit, never below one byte, and a third refusal fails the write with the provider's error. A refused request of several texts does not say which was too long, so each of its texts is first sent again on its own, and only a text refused alone is cut: a text the provider takes is embedded whole even when another text of its request was too long. The cut texts of a retry are each sent on their own too, so a cut the provider takes is never halved because another text was still too long. These single sends go 16 at a time. Any other failure while they run (a 5xx, a 429, a timeout) fails the whole request, which is retried as a failure of the first send is. A text is sent at most three times on its own, four when it first went in a refused request of several. A model with no known limit is never cut: its refusal fails the write as the provider gave it, for example `embedding provider returned 400 Bad Request: {"error":{"message":"input too long"}}`.

# `defra.chunk.embed.replicate`: A peer gets the vectors with the chunks

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_replicate::a_peer_gets_the_vectors_without_calling_the_model"]

With `Article` and `Article__body_chunk` replicated from one node to another, an article created on the first gives the second the same chunks, and then, as an update of each chunk, the same vectors. The model is asked only by the first node, once per chunk, and the second node's embedding status shows `pending: 0`. The second node builds none of these chunks itself when it merges the article, so it holds each chunk once.

# `defra.chunk.embed.replicate_cleanup`: A peer's merge deletes the chunks with vectors its text no longer uses

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_replicate::a_peers_merge_deletes_the_chunks_its_text_no_longer_uses"]

A second node that syncs a three-paragraph article from the first gets its three chunks with their vectors. After the first node cuts the body to its first two paragraphs and the second syncs the article again, the second holds exactly the two chunks of the new body, each with its vector, though no chunk delete reached it, and it never asks the model.

# `defra.chunk.embed.search`: Passage search ranks chunks across articles

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_search::passage_search_ranks_chunks_across_articles"]

With three articles about engines, rivers and music, `Article__body_chunk(order: {_alias: {sim: DESC}}, limit: 2) { text sim: SIMILARITY(body_v: {vector: [1, 0, 0]}) source { title } }` returns the two chunks of the rivers article, each with similarity 1 and `source { title }` `rivers`.

# `defra.chunk.embed.search_source`: Passage search reads only chunks of matching sources

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_source::passage_search_reads_only_chunks_of_matching_sources", "chunk::embed_source::passage_search_keeps_storage_order_for_tied_sources"]

With only a string equality filter on a source field, such as `Book__body_chunk(filter: {source: {title: {_eq: "Moby-Dick"}}}, order: {_alias: {sim: DESC}}, limit: 3)`, the search scores chunks of every matching book, even when books share a title. It applies access checks before scoring and the limit after ranking. Chunks with tied scores keep the same storage order as the unfiltered chunk scan. The chunk scan in `@explain(type: execute)` reports reads only for matching books' chunks and no chunk reads for a missing title, with or without a title index. The exact search still reports `VECTOR_INDEX_UNUSED` with reason `filter` when there is a vector index on the scoring field.

# `defra.chunk.embed.search_access`: Passage search shows only chunks the reader may read

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_search::passage_search_shows_only_chunks_of_readable_articles"]

Under a local policy, with Alice's article about rivers and a public article about engines created with no identity, the same search returns Alice's two chunks to Alice, and the public article's two chunks, with similarity 0, to Bob and to a request with no identity. A filter selecting only Alice's title still shows her chunks to Alice and returns an empty page to Bob. The filtered execute explain reports zero chunk document, field and index reads to Bob.

# `defra.chunk.passage`: Passage search through the vector index

- **Parents:** ["defra.chunk.embed"]

`Article__body_chunk(order: {_alias: {sim: DESC}}, limit: k, offset: m)` with one `sim: SIMILARITY(body_v: ...)`, no filter and no `docID`, is answered by the vector index on `body_v`. The index returns the nearest chunks, each goes through the same read check as a chunk query without a limit, and the search asks for twice as many while fewer than `k + m` chunks pass. The page holds the best of all the chunks the index returned, a nearer one an approximate index found only in a wider search included. It gives up, as a ranking of articles does (`defra.chunk.rank`), and then checks and scores every chunk: when asking again would take more than 4096 chunks for each row the page needs, when the index returns nothing new, or when it returns fewer chunks than asked for and the page is still short. With an exact index (flat) the page is the one the query without a limit starts with, in the same order, but for chunks the index doesn't hold (`defra.chunk.passage.not_indexed`). An approximate index such as HNSW, the default, can miss a near chunk, but it never leaves a page short while the reader may see more chunks. Equal scores of different vectors can differ in the last digits of the index's 32-bit vectors, and then the index's order decides which of them makes the page.

The index holds no chunk without a vector, and under COSINE none whose vector is zero or too short to have a direction (a squared length below 1e-30). What a page shows of those is in `defra.chunk.passage.not_indexed`.

# `defra.chunk.passage.index_answers`: A page reads only the chunks the index returned

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_index_answers::a_page_reads_only_the_chunks_the_index_returned"]

With a flat vector index on `body_v`, an article whose first paragraph is about rivers and whose 40 other paragraphs are about music, and one about rivers and engines, `Article__body_chunk(order: {_alias: {near: DESC}}, limit: 2) { text near: SIMILARITY(body_v: {vector: [1, 0, 0]}) }` returns the rivers chunk with similarity 1 and the rivers and engines chunk with 0.7071, with no warning. Under `@explain(type: execute)` the scan names the chunk collection's vector index in `vectorIndex`, reads it once and fetches two documents.

# `defra.chunk.passage.source`: A passage shows its article

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_index_answers::a_passage_shows_its_article"]

With the same articles, the same query with `source { title }` returns each chunk with its article's title, and the scan of the chunks still fetches two documents.

# `defra.chunk.passage.offset`: An offset skips the nearest passages

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_index_answers::an_offset_skips_the_nearest_passages"]

With the same articles, `limit: 1, offset: 1` returns the rivers and engines chunk. The scan fetches two documents, the one it skips and the one it shows.

# `defra.chunk.passage.order_ties`: Equal scores keep the order of the unlimited query

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_index_answers::equal_scores_keep_the_order_of_the_unlimited_query"]

With two articles of four paragraphs about rivers each, `limit: 5` and `limit: 2, offset: 3` return the same documents, in the same order, as those places of the query with no limit.

# `defra.chunk.passage.access`: A page holds only chunks the reader may read

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_access::a_page_holds_only_chunks_the_reader_may_read", "chunk::passage_access::a_deleted_article_and_a_replaced_paragraph_leave_the_page"]

Under a local policy, with Alice's article of 20 paragraphs about rivers and a public article about engines, `limit: 1` returns one of Alice's chunks, with similarity 1, to Alice, and the public chunk, with similarity 0, to Bob and to a request with no identity. Once Alice makes Bob a reader, it returns one of hers to Bob. Once she removes him, it returns the public chunk to Bob again. When Alice edits her article to be about music, `limit: 1` for `[1, 0, 0]` and for `[0, 0, 1]` shows her no chunk about rivers. Once she deletes it, it returns the public chunk to her.

# `defra.chunk.passage.hidden_counts`: Execute explain tells nothing of hidden chunks

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_access::execute_explain_counts_only_the_passages_shown"]

Where the article has a policy, or an app read validator governs the article or the chunk collection, `@explain(type: execute)` counts only the rows the scan handed up: `docFetches` and `fieldFetches` count them, `indexFetches` is 1 when there is a row and 0 when there is none, however often the search widened, and there is no `fallback`. With the articles of `defra.chunk.passage.access`, `limit: 1` reports one document and one index fetch to Alice and to Bob alike. With Alice's article alone, Bob gets no rows and the scan reports no documents and no index fetches.

# `defra.chunk.passage.own_app`: A page holds no chunk the app refuses

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_own_app::a_page_holds_no_chunk_the_app_refuses"]

With an app read validator that refuses every read of `Article__body_chunk`, or every read of `Article`, `limit: 1` returns `[]`, with no warning, where an open node returns the article's chunk.

# `defra.chunk.passage.copies`: A page shows each chunk once

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_copies::a_page_shows_each_chunk_once_with_the_copy_the_listing_shows"]

On a node that holds two copies of each of three chunks, its own and one from a peer that encrypted the same text with a key of its own, `limit: 3` returns three different texts, each with the document and the score the query with no limit shows for it.

# `defra.chunk.passage.fallback`: An index that can't fill the page falls back to every chunk

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_fallback::an_index_that_cannot_fill_the_page_falls_back_to_every_chunk"]

With three chunks, `limit: 5` returns all three, best first. Under `@explain(type: execute)` the scan names the chunk vector index, reads it once, then reads every chunk, six documents in all, and reports `fallback: "ranOut"`. `fallback` is `"budget"` or `"nothingNew"` when the search gave up for those reasons.

# `defra.chunk.passage.not_indexed`: A chunk the index doesn't hold fills only a short page

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_fallback::a_chunk_the_index_does_not_hold_fills_only_a_short_page", "chunk::passage_fallback::a_single_vector_field_shows_unindexed_documents_the_same_way"]

A limited passage search shows a chunk without a vector, or under COSINE one with a zero vector, only when the index can't fill the page, as a single-vector field does. With a chunk about gardens, whose vector is `[0, 0, 0]`, then one about rivers and one about engines, the query with no limit returns rivers (1), gardens (0) and engines (0), `limit: 2` returns rivers and engines, and `limit: 3` returns all three. Three documents with those vectors in an ordinary collection with a flat COSINE index on the field give the same three sets of rows; only its `limit: 3` lists engines before gardens, since among equal scores a document scan lists the ones its index returned first.

# `defra.chunk.passage.unrouted`: Other passage queries score every chunk and say why

- **Parents:** ["defra.chunk.passage"]
- **Scenarios:** ["chunk::passage_unrouted::other_passage_queries_score_every_chunk_and_say_why"]

A passage search warns `VECTOR_INDEX_UNUSED` and checks and scores every chunk it asks about when it has a filter or a `docID` (reason `filter`), no limit (`noLimit`), an ascending order (`notOrderedBySimilarityDesc`), or `showDeleted: true` (`showDeleted`).

# `defra.chunk.embed.failure`: A failing model leaves the chunks owed until it answers

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_failure::a_failing_model_leaves_the_chunks_owed_until_it_answers"]

While the model answers every request with 500, adding an article with three paragraphs succeeds. `Article__body_chunk` lists its three chunks, each with `body_v` `null`, and the embedding status of `Article__body_chunk` becomes `pending: 3`, `failing: 3` and `error: "embedding provider returned 500 Internal Server Error"`. Once the model answers again, with no other write, every chunk gets its vector after the retry that is due, and the status shows `pending: 0`, `failing: 0` and no `error`. Retries wait a quarter of a second at first, twice as long after each failure, and a minute at most.

# `defra.chunk.embed.unreachable`: A node with no model running leaves the chunks owed

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_failure::a_node_with_no_model_running_leaves_the_chunks_owed"]

An `@embedding` always names a model, so a node with none set up is one whose URL nothing answers at. There, adding an article with three paragraphs succeeds, its three chunks have `body_v` `null`, and the embedding status of `Article__body_chunk` becomes `pending: 3`, `failing: 3` with a non-empty `error`.

# `defra.chunk.embed.backup`: A backup keeps the chunk vectors

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_backup::a_backup_of_an_article_holds_its_chunks", "chunk::embed_backup::importing_an_articles_backup_brings_its_chunk_vectors_without_the_model"]

A block backup of `Article` also holds `Article__body_chunk`: every chunk document of the article with its whole history, `body_v` included, so the vectors come back with the blocks and an import needs no model: imported while the node's model fails, the article and every chunk's vector are there.

# `defra.chunk.embed.encrypted`: An encrypted article's chunks get their vectors

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_writes::an_encrypted_article_gets_its_chunk_vectors"]

Adding an article with `body` encrypted asks the model for each chunk once, and every chunk holds its vector. The update that writes a chunk's vector is encrypted like the chunk: its `body_v` delta in `_commits` is not the plain encoding of the vector.

# `defra.chunk.embed.upsert`: An upsert embeds the chunks it creates

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_writes::an_upsert_embeds_the_chunks_it_creates"]

An `upsert_Article` that finds no article creates one, asks the model for each of its chunks once, and every chunk holds its vector.

# `defra.chunk.embed.deferred`: Chunk vectors follow the write

- **Parents:** ["defra.chunk.embed"]

A write that makes chunks commits without their vectors and records, in the same transaction, that each new chunk is owed one. This is so for every write and every node, with no setting to turn it on or off. The node that wrote the chunks asks the model in the background, many chunks per request, and writes the vectors as updates of their chunks in transactions of their own. The record survives a restart and a failing model, and goes only when the vector is written or the chunk is gone. A chunk without a vector is not found by a search through the vector index and scores `null` elsewhere, as a chunk of an article with no body does. A node asks the model only for the chunks it wrote: a peer gets the vector as an update of the chunk.

# `defra.chunk.embed.deferred.commit_first`: A write commits before its chunk vectors

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::a_write_commits_before_its_chunk_vectors"]

While the model holds back every answer, adding an article with four paragraphs returns its `_docID`. `Article__body_chunk { text body_v }` then lists its four chunks, each with `body_v` `null`, and the embedding status of `Article__body_chunk` shows `pending: 4` and `failing: 0`. Once the model answers, every chunk holds the vector the model gave for its own text, and the status shows `pending: 0`.

# `defra.chunk.embed.deferred.status`: The embedding status counts the chunks still owed

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::the_embedding_status_counts_the_chunks_still_owed"]

The embedding status of a collection is `{"pending": <n>, "failing": <m>}`, with `"error": "<text>"` when `failing` is above 0: `pending` counts the live chunks of the collection this node owes a vector, `failing` those among them whose last try failed, and `error` says why one of them did. It is read through `DB::embedding_status`, `GET /api/v0/collections/{name}/embeddings` and `defradb client collection embeddings --collection-name <name>`. A collection with no embedding, or whose chunks all have vectors, shows `{"pending": 0, "failing": 0}`. Go has no embedding status, so a Go node reports this scenario as unsupported.

# `defra.chunk.embed.deferred.status_unknown`: The embedding status of an unknown collection fails

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::the_embedding_status_of_an_unknown_collection_fails"]

The embedding status of a collection that does not exist fails with `collection 'Missing' not found`.

# `defra.chunk.embed.deferred.status_access`: The embedding status needs the permission to get a collection

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::the_embedding_status_needs_the_permission_to_get_a_collection"]

On a node with node access control, the embedding status is refused with `not authorized to perform operation` to an identity without the permission to get a collection, and answered to the node's owner.

# `defra.chunk.embed.deferred.search_meanwhile`: Search skips the chunks still owed a vector

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::search_skips_chunks_still_owed_a_vector"]

With an article about rivers whose chunks have their vectors, and a second article about rivers added while the model holds back its answers, `Article__body_chunk(order: {_alias: {sim: DESC}}, limit: 2) { sim: SIMILARITY(body_v: {vector: [1, 0, 0]}) source { title } }` returns only the first article's chunks. `Article(order: {_alias: {sim: DESC}}, limit: 2) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0]}) }` returns the first article with similarity 1 and the second with similarity `null`. Once the model answers, both articles have similarity 1 and the passage search with `limit: 4` returns the chunks of both.

# `defra.chunk.embed.deferred.part_embedded`: An article some of whose chunks wait ranks by the others

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::an_article_some_of_whose_chunks_wait_ranks_by_the_others"]

An article with a paragraph about music and one about engines, whose chunks have their vectors, gets its second paragraph changed to one about rivers while the model holds back its answers. With another article about rivers and engines, `Article(order: {_alias: {sim: DESC}}, limit: 2)` returns that other article with similarity 0.7071 and then the edited one with similarity 0. Once the model answers, the edited article comes first with similarity 1.

# `defra.chunk.embed.deferred.own_text`: An owed chunk gets the vector of its own text

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::a_paragraph_inserted_before_an_owed_chunk_leaves_it_its_own_vector"]

While the model holds back its answers, an article with two paragraphs is added, and then a paragraph is inserted before them. Once the model answers, `Article__body_chunk` holds the three chunks of the new text, each with the vector of its own text, and the model was asked for each of the three texts once.

# `defra.chunk.embed.deferred.deleted`: A chunk deleted before its vector never gets one

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::a_chunk_deleted_before_its_vector_never_gets_one", "chunk::embed_deferred::an_article_deleted_before_its_vectors_leaves_nothing_owed", "db::chunk::embed::race_tests::a_chunk_deleted_after_the_plan_gets_no_vector", "db::chunk::embed::race_tests::a_delete_that_commits_first_aborts_the_write_back"]
- **Scope:** "the database tests read the deleted chunks, which no client can read"

While the model holds back its answers, an article with three paragraphs is added and its second paragraph is changed. Once the model answers, `Article__body_chunk` holds exactly the three chunks of the new text, each with its vector, and the embedding status shows `pending: 0`. An article deleted while the model holds back its answers leaves `Article__body_chunk` empty once the model answers, and the status shows `pending: 0`. In both cases a deleted chunk, which no client can read, holds no vector and has no vector update.

# `defra.chunk.embed.deferred.truncated`: Truncating, purging or deleting the collection leaves nothing owed

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::truncating_an_article_while_its_chunks_wait_leaves_nothing_owed", "chunk::embed_deferred::purging_an_article_while_its_chunks_wait_leaves_nothing_owed", "chunk::embed_deferred::deleting_a_collection_while_its_chunks_wait_leaves_nothing_owed", "db::chunk::embed_deferred::a_truncated_parents_notes_drain_without_the_model", "db::chunk::embed_deferred::a_purged_articles_notes_drain_without_the_model", "db::chunk::embed_deferred::a_deleted_collections_notes_drain_without_the_model", "db::chunk::embed_deferred::however_a_collection_is_deleted_its_notes_go", "db::chunk::embed_deferred::the_task_drops_the_notes_of_a_collection_deleted_in_any_way", "db::chunk::embed_deferred::notes_of_the_transaction_that_deletes_the_collection_go", "db::chunk::embed_deferred::a_collection_that_comes_back_keeps_its_new_notes"]
- **Scope:** "the testo tests cover what a client sees (the status, and that the model is asked only for what is still owed); the database tests cover the notes in the store and the deletes no testo action reaches"

Truncating `Article`, or purging an article, while the chunks wait leaves the embedding status at `pending: 0`, and the next pass drops their records without asking the model. Deleting the collection drops the records the same way, however it is deleted: by name, by version, by a patch, or in an explicit transaction, also when that transaction itself wrote and purged the article whose chunks are owed. A collection that still has a version keeps its records.

# `defra.chunk.embed.deferred.index_rebuild`: Chunks wait through an index rebuild

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_admin::an_index_added_while_chunks_wait_leaves_them_owed", "db::chunk::embed_deferred::chunks_that_wait_while_their_indexes_are_rebuilt_get_their_vectors"]
- **Scope:** "the database test rebuilds the chunk collection's own indexes, which no client can"

Adding an index to the article collection while its chunks wait leaves them owed, and once the model answers every chunk gets its vector and the index finds the articles. Rebuilding the chunk collection's indexes while its chunks wait changes nothing they are owed, and their vectors are found through the rebuilt index.

# `defra.chunk.embed.deferred.restart`: Owed chunks are embedded after a restart

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::owed_chunks_are_embedded_after_a_restart"]

While the model answers every request with 500, an article with three paragraphs is added and the node is stopped. After the node starts again with the model answering, with no other write, every chunk holds its vector and the embedding status shows `pending: 0`. The model is asked for each chunk once after the restart.

# `defra.chunk.embed.deferred.batch`: The model is asked for many chunks per request

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::many_chunks_share_a_model_request"]

Adding an article with 600 paragraphs, one chunk each, asks an OpenAI-compatible model in three requests of at most 256 texts. A book of any length is embedded, a page of its chunks after the other, and a model that can't answer that many texts in time is asked for fewer. Ollama's API takes one text per request, so there each chunk is a request of its own. Every chunk then holds the vector the model gave for its own text.

# `defra.chunk.embed.deferred.refused_text`: A text the model refuses holds up no other chunk

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::a_text_the_model_refuses_holds_up_no_other_chunk"]

When the model answers 400 to any request holding one of an article's three paragraphs, and answers every other, the other two chunks get their vectors, asked for in smaller requests. The refused chunk stays owed: the status becomes `pending: 1`, `failing: 1` and `error: "embedding provider returned 400 Bad Request"`. A refused text is one the model answered with a 4xx status about the request, or with no usable vector. A model that can't be reached, gives no answer in time, or answers 401, 402, 403, 404, 405, 407, 408, 421, 425, 426, 429 or 5xx is down: the page stops, its chunks stay owed, and the collection waits for its retry.

# `defra.chunk.embed.deferred.refused_first`: More refused texts than a page holds hold up no chunk behind them

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_refused::more_refused_texts_than_a_page_hold_up_no_chunk_behind_them"]

When the model answers 400 to any request holding one of an article's first 300 paragraphs, its last paragraph, behind them, gets its vector, and the status becomes `pending: 300`, `failing: 300` and `error: "embedding provider returned 400 Bad Request"`. An article added after that gets its vector while the 300 stay owed. A model that refuses everything, for example because its name is wrong, looks the same: each retry asks for other chunks, with at most 128 refused requests per page. Once the model refuses nothing any more, every chunk gets its vector.

# `defra.chunk.embed.deferred.refused_among`: Refused texts among others are found at once

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_refused::refused_texts_among_others_are_found_without_waiting_for_retries"]

When the model answers 400 to any request holding one of five of an article's 41 paragraphs, the other 36 get their vectors and the status becomes `pending: 5` and `failing: 5` without waiting for retries.

# `defra.chunk.embed.deferred.error_text`: The status shows nothing the model wrote

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_refused::the_status_shows_the_kind_of_failure_and_nothing_the_model_wrote", "db::chunk::embed_error::no_log_holds_what_the_model_wrote", "db::chunk::embed_error::a_plain_embedding_still_tells_its_writer_what_the_model_wrote"]
- **Scope:** "the log and the error of a write that waits for its model are read by database tests"

A model may repeat the text it was sent, or a part of its API key, in its answer. The embedding status and the log name the kind of failure and, when the model answered, its HTTP status, and nothing from the answer: `embedding provider returned <status>`, `embedding provider gave no answer in time`, `embedding provider could not be reached`, `embedding provider's answer could not be read`, `embedding provider's answer holds no usable vector`, or `embedding provider could not be asked`. The error of a write that waits for its model, an embedding of a field that is not chunked, still holds the answer, since it goes to the writer of the text.

# `defra.chunk.embed.deferred.wrong_length`: A vector of the wrong length holds up no other chunk

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::a_vector_of_the_wrong_length_holds_up_no_other_chunk"]

When the model answers one of an article's three paragraphs with a vector of two dimensions, and the index holds three, the other two chunks get their vectors and that one stays owed: the status becomes `pending: 1` and `failing: 1` with an `error` that ends with `expects 3 dimensions, got 2`. The same holds for any number of such chunks: with three of an article's four paragraphs, the fourth gets its vector and the status becomes `pending: 3` and `failing: 3`.

# `defra.chunk.embed.deferred.key_failure`: A chunk whose key or signature fails holds up no other chunk

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["db::chunk::embed_page::a_chunk_whose_key_fails_holds_up_no_other"]
- **Scope:** "a database test: no client can make the key of one chunk fail"

The vector update of a chunk may need a key from the KMS or a remote signature. When that of one of an encrypted article's three chunks fails, the other two get their vectors and that chunk stays owed until a later try gets it.

# `defra.chunk.embed.deferred.busy_page`: A long page lands while its chunks are edited

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["db::chunk::embed_page::a_page_lands_under_a_steady_stream_of_edits"]
- **Scope:** "a database test: no client can time an edit inside the page's transaction"

A page of many chunks is written in one transaction, which runs again when an edit deletes one of them meanwhile. Each run that loses is followed by one that writes half as many chunks, so the page lands also when every run of it meets such an edit, and every chunk that stays gets its vector.

# `defra.chunk.embed.deferred.hanging_model`: A model that hangs holds up only its own collection

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_lanes::a_model_that_hangs_holds_up_only_its_own_collection"]

On a node with two collections whose model takes every request and answers none, the chunks of an article in a third collection, added after theirs, get their vectors within seconds. At most four collections are embedded at the same time, and at most two of them may be ones whose last try failed.

# `defra.chunk.embed.deferred.local_work`: A model that hangs holds up no work that asks no model

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["db::index::deferred_task::a_model_that_hangs_holds_up_no_deferred_index", "db::index::deferred_task::a_failing_index_holds_up_no_chunk_vector"]
- **Scope:** "a database test: no client can see when a deferred index moves its entry"

While a model hangs, a deferred index still moves the entries it owes, and while a deferred index fails, chunks still get their vectors. Neither's status shows the other's work as failing.

# `defra.chunk.embed.deferred.kept`: A write owes the chunks it keeps that have no vector

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_kept::an_edit_owes_the_vectors_of_the_chunks_it_keeps", "chunk::embed_kept::an_edit_in_a_transaction_owes_the_vectors_of_the_chunks_it_keeps", "chunk::embed_kept::a_merge_owes_the_chunks_it_keeps_nothing", "db::merge::chunk_kept::an_update_owes_the_lone_chunk_it_reuses", "db::merge::chunk_kept::an_update_owes_every_copy_it_keeps", "db::merge::chunk_kept::an_update_owes_a_kept_chunk_that_holds_its_vector_nothing", "db::merge::chunk_kept::a_create_owes_the_chunks_that_arrived_before_it", "db::merge::chunk_kept::an_update_in_a_transaction_owes_the_chunk_it_reuses", "db::chunk::embed_deferred::a_chunk_owed_twice_is_embedded_once"]
- **Scope:** "the database tests deliver one chunk before its article, or two copies of one, which no client can order"

A node holds an article's chunks from a peer that never sent their vectors. When a write of that node sets the article's text, the node owes a vector to every chunk the text keeps that has none, as it does to those it makes: an update, a create of the same article, inside and outside an explicit transaction, whether the text has one copy of the chunk here or several, and whether or not the commit the chunk names has arrived. A kept chunk that holds its vector is owed nothing, and one owed already is embedded once. A merge owes nothing.

# `defra.chunk.embed.deferred.peer_vector`: A peer's delta that is no vector is refused

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["db::merge::chunk_vector_update::a_delta_that_is_no_vector_of_the_declared_length_is_refused", "db::merge::chunk_vector_update::a_refused_delta_is_refused_in_any_order"]
- **Scope:** "a database test: no client can write a chunk's vector, so none can send a bad one"

A delta of a chunk's vector field that arrives from a peer must be a vector: a list of finite numbers, as many as the field's vector index declares, or at least one when it has none. A null, another value or a list of another length is refused with `a chunk's vector must be <n> numbers. Field: <field>`, or with `a chunk's vector must be a list of numbers. Field: <field>` when no length is declared. The delta alone decides, not what the chunk holds, so every node decides the same in whatever order it gets them. Another vector of the declared length is taken (`defra.chunk.embed.deferred.peer_order`).

# `defra.chunk.embed.deferred.access`: The vector update follows the parent's access

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::a_private_articles_chunks_get_their_vectors_and_stay_private"]

Under a local policy, an article Alice adds gets the vectors of its chunks, though no identity writes them. Alice's passage search returns its chunks with similarity 1. For Bob and for a request with no identity, the same search returns `[]` and `_commits` of a chunk, its vector update included, is empty.

# `defra.chunk.embed.deferred.access_peer`: A private article's vectors stay private on a peer

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_access_p2p::a_private_articles_vectors_stay_private_on_a_peer", "chunk::embed_access_p2p::without_the_update_permission_a_peer_stores_the_chunks_without_vectors", "chunk::embed_access_p2p::a_grant_after_the_refusal_lets_a_new_sync_bring_the_vectors"]

Two nodes hold `Article` under the same local policy, and both hosts opt `Article` into genesis read access, so each node registers the signer of a replicated genesis as its owner (`defra.acp.local_incoming_genesis`) and the second may read an article Alice adds on the first while its model holds back its answers. The second syncs the article and its chunks, and after the model answers, their vectors. There too Alice's passage search returns the chunks with similarity 1, and for Bob and for a request with no identity it returns `[]` and `_commits` of a chunk, its vector update included, is empty. The second node never asks the model.

The node that saved the text computes the vectors, and it signs that later update with its own background identity (`defra.chunk.embed.deferred.signed`). A peer takes the vectors of a protected article only when that signer may update the article where they arrive. Without that permission the peer stores the article and its chunks and their first commits, but no vector: a passage search returns none of them and `_commits` of a chunk holds no vector update. A later grant of the permission by itself brings no vector: the next sync of the chunks after the grant is what brings them; a public article's vectors arrive without a grant.

# `defra.chunk.embed.deferred.signed`: The node signs a chunk's vector update

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_deferred::a_signing_node_signs_the_vector_update", "chunk::embed_deferred::a_node_that_does_not_sign_writes_the_vector_update_unsigned"]

On a node that signs its blocks, the update that writes a chunk's vector is signed with the node's own key, whoever wrote the article: its `_commits` entry names the node's public key, while the chunk's first commit stays unsigned. A peer that receives it merges it, and holds the same chunk `_docID`s and vectors as the writer. A node that does not sign its blocks writes the update unsigned. The node keeps no identity, token or key of the request that wrote the article.

# `defra.chunk.embed.deferred.peer_order`: A peer drops a vector that arrives after the chunk's delete

- **Parents:** ["defra.chunk.embed.deferred"]
- **Scenarios:** ["chunk::embed_peer_order::a_late_vector_reaches_a_live_chunk_and_brings_no_deleted_one_back", "db::merge::chunk_vector_update::a_vector_that_reaches_a_peer_after_the_chunks_delete_is_dropped", "db::merge::chunk_vector_update::a_vector_that_follows_its_chunk_merges_and_may_change", "db::chunk::guard::a_merged_chunk_takes_a_vector_and_no_other_change"]
- **Scope:** "the database tests cover what no client can see or write: what a deleted chunk holds, and a change of another field"

A peer that has deleted a chunk, by the writer's delete or by its own merge of the article, drops a later vector update of that chunk: the chunk stays deleted, holds no vector, and is not found by the passage search. A peer that has the chunk live takes its vector update, also when the chunk already holds a vector, since two nodes that wrote the same commit embed its chunks each; the vectors merge by last-writer-wins, and every node ends with the same one. A peer refuses a later update that changes a chunk's `_sourceID`, `text`, `hash` or `sourceCID` with `a chunk cannot change after it is created. Field: <field>`.

# `defra.chunk.embed.batches`: Large writes get their chunk vectors in bounded batches

- **Parents:** ["defra.chunk.embed"]
- **Scenarios:** ["chunk::embed_batches::a_large_edit_embeds_all_its_chunks_in_bounded_batches", "chunk::embed_batches::each_window_of_a_slow_edit_gets_its_own_deadline"]

A chunked write's chunks get their vectors after it commits (`defra.chunk.embed.deferred`), a page at a time. Each OpenAI-compatible request holds at most 256 texts, and one call to the model's service holds at most 1,024, the four requests one model's endpoint sends at once. Each call has its own 75-second deadline, shared by its requests and counted from when they are queued, so a later call never waits on an earlier one's time; another collection's work for the same model shares the endpoint's four requests, and time a call waits behind it counts against that call's deadline. After an edit to 1,025 chunks, the model was asked for each chunk once, in requests of at most 256 texts, and every chunk holds its vector. With a model that takes 25 seconds per request, an edit to 3,073 chunks, longer than one deadline, still gets every vector. A failed request fails no write: its chunks stay owed until the model answers (`defra.chunk.embed.failure`).

# `defra.chunk.rank`: Ranking articles by their best chunk

- **Parents:** ["defra.chunk.embed"]

`SIMILARITY(body_v: ...)` on `Article`, where `body_v` embeds a `@chunk` field, scores each article by its best chunk: the highest similarity among the chunks its current text lists. Each article appears once. A query the vector index can answer, as for a single-vector field, reads the chunk index nearest first and widens until the chunks it read name enough articles. When they can't, it scores every article, with the score an unrouted query gives it: from the chunks the index returned (`defra.chunk.rank.ran_out`), and from the stored chunks it did not return, because it missed them (`defra.chunk.rank.probed`) or holds no entry for them (`defra.chunk.rank.unindexed`). When the search reached its candidate budget, or the chunks the index did not return are more than 4096, every article is scored from its listed chunks instead. When the chunks' source index is available, each widened search excludes the chunks of articles already accepted and asks for one chunk more than the articles it still needs; such a scoped search also widens until its own batch shows a chunk scoring below the last article on the page, so an article tied with that one is still found (`defra.chunk.rank.distinct_candidates`). The first search is not scoped: when its chunks already name enough articles it stops there, as a single-vector field's search does, so an article whose chunk ties with the last one but falls outside that first batch is left out. A routed article's score is the best of the chunks the index returned that its current text lists and the reader may read: the index's answer is the answer, as for a single-vector field, and no other chunk of the article is read. With an exact index (flat) that is its best listed chunk's. An approximate index such as HNSW, the default, can miss an article's best chunk, so it can score an article lower or leave out an article an exact one would return. Any other query scores every article from its listed chunks, with the same `VECTOR_INDEX_UNUSED` warning a single-vector field gives.

# `defra.chunk.rank.best_chunk`: Articles rank by their best chunk, through the chunk index

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_best_chunk::articles_rank_by_their_best_chunk_through_the_chunk_index"]

With an article whose second paragraph is about rivers, one about rivers and engines, and one about music, `Article(order: {_alias: {sim: DESC}}, limit: 2) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0]}) }` returns the first with similarity 1 and the second with similarity 0.7071. Under `@explain(type: execute)`, the article scan names the chunk collection's vector index in `vectorIndex` and reads it once.

# `defra.chunk.rank.distinct_candidates`: Candidate searches move past articles already found

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_best_chunk::many_near_chunks_do_not_hide_the_next_article"]

When one article has many chunks nearer than the best chunk of the next article, a routed ranking with a source index excludes the first article's chunks from further candidate searches once a current, readable chunk has qualified it. The search can find the next article without widening across the first article's chunks or fetching lower-ranked articles to fill a widened batch. The lookup that lists an article's chunks reads no more index entries in total than the candidates the search has left to read; when it fills that limit the list may be incomplete, so the search stops excluding and widens unscoped, and once it has looked up any entry it keeps settling ties for a page it fills. It asks for one chunk more than the articles it still needs while the page is not full, and doubles the batch once it is, stopping once a batch shows a chunk scoring below the page's last article, so an article tied with the last one is still found. Each returned article is scored from the chunks the index returned, as in `defra.chunk.rank`.

# `defra.chunk.rank.hnsw_breadth`: Repeated embeddings cannot hide a match within search breadth

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_best_chunk::default_hnsw_finds_the_match_among_repeated_chunks"]

When the default HNSW chunk index contains at most 64 stored vectors, a similarity query with `limit: 1` returns the best matching article even when many indexed chunks share an embedding. With forty music paragraphs, one rivers paragraph and one separate music article, a query for rivers returns the article containing the rivers paragraph with similarity 1.

# `defra.chunk.rank.index_answers`: A routed article reads only the chunks the index returned

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_index_answers::a_routed_article_reads_only_the_chunks_the_index_returned"]

With an exact (`flat`) vector index on `body_v`, an article whose first paragraph is about rivers and whose 40 other paragraphs are about music, and one about rivers and engines, `Article(order: {_alias: {sim: DESC}}, limit: 1) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0]}) }` returns the first with similarity 1. Under `@explain(type: execute)`, the article scan reads the chunk vector index once and fetches two documents: the rivers chunk and its article, none of the article's 40 music chunks.

# `defra.chunk.rank.filtered`: A filtered query scores the matching articles without the index

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_filtered::a_filtered_query_scores_the_matching_articles_without_the_index"]

With three draft articles about rivers and one titled `kept` about rivers and engines, the same query with `limit: 1, filter: {title: {_eq: "kept"}}` returns `kept` with similarity 0.7071, scored from its chunks. It warns `VECTOR_INDEX_UNUSED` with reason `filter`, as a single-vector field does: a scalar filter can change which articles qualify before the similarity order.

# `defra.chunk.rank.unrouted`: An unrouted query scores every article from its chunks

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_unrouted::a_query_without_a_limit_scores_every_article_from_all_its_chunks"]

Without a limit the same query returns every article, best first, each scored by its best chunk, with the warning `VECTOR_INDEX_UNUSED` whose detail is `{"field": "body_v", "reason": "noLimit"}`.

# `defra.chunk.rank.superseded`: A replaced chunk never ranks its article

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_superseded::a_replaced_chunk_does_not_rank_its_article"]

An article about rivers, edited to be about music, has only its music chunk left in `Article__body_chunk`, since the edit deleted the rivers chunk, and its score is its music chunk's, 0. With another article about rivers and engines, `limit: 1` returns that other article, and `limit: 2`, or no limit at all, returns it and then the edited article with similarity 0.

# `defra.chunk.rank.access`: A reader ranks only the articles they may read

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_access::a_reader_ranks_only_the_articles_they_may_read_through_a_grant_and_a_delete", "chunk::rank_access::a_revoked_reader_stops_ranking_the_article", "chunk::rank_access::a_protected_chunk_embedded_similarity_warns_that_a_filter_kept_it_off_the_index"]

Under a local policy, with Alice's article about rivers and a public article about engines created with no identity, `limit: 2` returns both to Alice, hers first with similarity 1. `limit: 1` returns the public article, with similarity 0, to Bob and to a request with no identity, though Alice's article is nearer. Once Alice makes Bob a reader, `limit: 1` returns her article to Bob, and still the public one to a request with no identity. Once she deletes it, `limit: 1` returns the public article to Bob and to Alice. Once she removes Bob as a reader instead, `limit: 1` returns the public article to Bob again, and still hers to her. On that collection the ranking runs through the article's chunks behind the read check, not through the collection's vector index, and the query warns `VECTOR_INDEX_UNUSED` with reason `filter` for `body_v`.

# `defra.chunk.rank.own_app`: A chunk its own app check refuses never scores its article

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_own_app::a_chunk_its_own_app_check_refuses_never_scores_its_article", "db::chunk::rank::a_chunk_its_own_app_check_refuses_never_scores_its_article"]

With an app read validator that governs only `Article__body_chunk` and refuses the reader, `Article__body_chunk { _docID }` returns `[]` and `Article(order: {_alias: {sim: DESC}}, limit: 1) { sim: SIMILARITY(body_v: ...) }` returns the article with similarity `null`. The query warns `VECTOR_INDEX_UNUSED` with reason `filter`: the chunk index can't run the chunks' own app check, so the article is scored from its listed chunks, each checked first.

# `defra.chunk.rank.offset`: An offset skips the best articles

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_best_chunk::an_offset_skips_the_best_articles"]

With the three articles of `defra.chunk.rank.best_chunk`, `limit: 1, offset: 1` returns the article about rivers and engines, with similarity 0.7071.

# `defra.chunk.rank.requested_docs`: Requested docIDs score only those articles

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_filtered::requested_doc_ids_score_only_those_articles"]

With an article about rivers and one about rivers and engines, `limit: 1, docID: [<the second>]` returns the second, with similarity 0.7071. The query is not routed through the chunk index: it scores only the requested articles, each from its listed chunks.

# `defra.chunk.rank.fallback`: An index that can't fill the page falls back to every article

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_fallback::an_index_that_cannot_fill_the_page_falls_back_to_every_article"]

With two articles that have chunks and one with no body, `limit: 3` returns all three, best first, the one with no body with similarity `null`. Under `@explain(type: execute)` the article scan names the chunk vector index, reads it twice with a source-index lookup to exclude the two articles already found, reads the index that lists the collection's chunks once, then reads every article, and reports `fallback: "nothingNew"`, the reason it gave up.

# `defra.chunk.rank.ran_out`: An index that ran out scores every article from what it returned

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_ran_out::an_index_that_ran_out_scores_every_article_from_what_it_returned", "db::chunk::rank_unindexed::one_index_read_confirms_the_chunks_of_any_number_of_articles"]

With an exact (`flat`) vector index on `body_v`, an article whose paragraphs are about rivers, music and music, one about rivers and engines, and one with no body, `Article(order: {_alias: {sim: DESC}}, limit: 5) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0]}) }` returns all three, best first: the first with similarity 1, the second with 0.7071, and the one with no body with `null`. The index holds fewer chunks than the query asks for. The query reads the index that lists the collection's chunks once, whatever the number of articles, and finds that the vector index returned every one. Each article then scores its best listed chunk among those, and an article the index returned no chunk for scores `null`; no chunk is read again. Under `@explain(type: execute)` the article scan reports `fallback: "ranOut"`, reads the chunk vector index once and the index that lists the chunks once, and fetches nine documents: the four chunks, the two articles they name, and the three articles it scans. A wider search that returns no chunk it hasn't returned already has run out too, and reports `fallback: "nothingNew"`.

# `defra.chunk.rank.probed`: An index that came up short costs no article its score

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_probed::an_article_whose_chunks_sit_in_an_unprobed_list_keeps_its_score"]

An index can run out without having returned every chunk it holds: a trained IVF_FLAT or IVF_PQ index searches only the lists it probes, and an HNSW or SSG index only the chunks its graph reaches. Then an article with a chunk the index did not return is scored from that chunk too. With `body_v` indexed by `ivfflat: {metric: COSINE, nlist: 2, nprobe: 1}`, an article of 40 paragraphs about rivers, one of 40 about music and a last one about music, music and rivers, and one with no body, `limit: 2` returns the first with similarity 1 and the second with similarity 0.4472, though its chunks all sit in the list the query does not probe, and `limit: 5` returns the one with no body after them, with `null`. Under `@explain(type: execute)`, `limit: 5` reports `fallback: "nothingNew"` and reads the 41 chunks the index did not return.

# `defra.chunk.rank.unindexed`: A chunk with no index entry still scores its article

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_unindexed::an_article_whose_only_chunk_has_no_index_entry_keeps_its_score", "chunk::rank_unindexed::a_chunk_with_no_index_entry_can_be_its_articles_best", "db::chunk::rank_unindexed::a_search_that_gave_up_scores_every_article_as_an_exhaustive_ranking_does"]

A COSINE index holds no entry for a vector with no usable direction: one that is all zeros, or whose squared length is below 1e-30. Such a chunk still scores: 0 for all zeros. With a `flat` COSINE index on `body_v`, an article about rivers, one about stones, whose only chunk's vector is `[0, 0, 0]`, and one with no body, `limit: 5` returns the first with similarity 1, the second with 0 and the one with no body with `null`. Under `@explain(type: execute)` the article scan reports `fallback: "ranOut"`, reads the chunk vector index once and the index that lists the chunks once, and reads two chunks: the one the vector index returned and the one it did not. With an article about rivers and one with a paragraph about rivers and one about stones, ranked by the vector `[-1, 0, 0]`, `limit: 5` returns the second article with similarity 0, its stones chunk's, above the first with similarity -1. With any algorithm and metric the scores are those the same query gives without a limit.

# `defra.chunk.rank.metric`: A chunk index with another metric ranks by it

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_metric::a_dot_product_index_ranks_by_dot_product"]

With `@index(vector: {dimensions: 3, hnsw: {metric: DOT}})` on `body_v`, an article about rivers and rivers ranks above one about rivers, with similarities 2 and 1.

# `defra.chunk.rank.stored_values`: Chunk similarity scores the stored `Float32` values

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_stored_values::chunk_similarity_scores_stored_float32_values"]

`SIMILARITY` on a chunk collection's `[Float32!]` embedding and on the article ranked by its chunks reads each element as the 32-bit value the field stores, as it does on a single-vector field (`defra.query.simple.similarity.stored_values`). A chunk embedding stored as `[0.1, 0, 0]` scored against `[1, 0, 0]` under `DOT` gives the article and its passage `0.10000000149011612`, not `0.1`.

# `defra.chunk.rank.wrong_length`: A query vector of the wrong length fails

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_unrouted::a_vector_of_the_wrong_length_names_the_chunk_field"]

`SIMILARITY(body_v: {vector: [1, 0]})` against 3-dimension chunk vectors fails with `source and vector must be of the same length. Source: 3, Vector: 2, Field: Article__body_chunk.body_v`.

# `defra.chunk.rank.nested`: A nested ranking scores only readable articles

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_nested::a_nested_ranking_scores_only_the_articles_the_reader_may_read"]

With `Author { articles: [Article] }`, `Article` under a local policy, an author `hidden` with only Alice's article about rivers and an author `shared` with another of hers and a public article with no body, `Author { name articles { title sim: SIMILARITY(body_v: ...) } }` gives Alice's two articles similarity 1 and the public one `null` for Alice, and only the public one for Bob. For Bob, the same query on `hidden` with a vector of the wrong length returns `hidden` with no articles, because his query never scores Alice's article. On an author `open` with a public article about engines, that query fails for Bob with `source and vector must be of the same length. Source: 3, Vector: 2, Field: Article__body_chunk.body_v`.

# `defra.chunk.rank.nested_alias`: A nested filter on scores waits for the scores

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_nested::a_nested_filter_on_scores_waits_for_the_scores"]

With an author's articles about music (`x`), rivers, and rivers and engines (`half`), `articles(filter: {_or: [{title: {_eq: "x"}}, {_alias: {sim: {_gt: 0.9}}}]})` returns `x` and `rivers`, `articles(filter: {_not: {_alias: {sim: {_gt: 0.5}}}})` returns `x`, and `articles(docID: [<half>], filter: {_alias: {sim: {_gt: 0.5}}})` returns `half`, while the same with `x`'s docID returns nothing.

# `defra.chunk.rank.nested_shape`: A nested ranking takes a filter, an order and a limit

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_nested::a_nested_ranking_takes_a_filter_an_order_and_a_limit"]

With the same articles, `articles(filter: {title: {_ne: "rivers"}}, order: {_alias: {sim: DESC}}, limit: 1)` returns `half`, with similarity 0.7071. Under `@explain`, the nested select shows the filter the query wrote.
# `defra.chunk.rank.grouped`: Rank books and their passages together

- **Parents:** ["defra.chunk.rank"]
- **Scenarios:** ["chunk::rank_grouped::grouped_similarity_limits_books_and_passages", "chunk::rank_grouped::grouped_similarity_breaks_ties_by_document_ids"]

On a generated chunk collection, `groupBy: [_sourceID]` with a positive outer
`limit` and a single `GROUP` selection with its own positive `limit` and
`order: {_alias: {score: DESC}}` returns books ordered by their best visible,
live passage when the outer order and both offsets are omitted. The inner score
alias names a `SIMILARITY` selection on the chunk vector. Each book returns up to the inner
limit of scored passages, best first. Ties between books use ascending source
document ID. Ties between passages in one book use ascending chunk document ID.
Books with no scored passages are omitted. Both limits apply even when one book
has enough passages to fill the entire result by itself.
The exact scan reads all visible chunks twice: once to select the books and
once to fill their passages.
