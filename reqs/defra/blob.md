# `defra.blob`: A field of bytes, a few bytes or many GB

- **Parents:** ["defra"]
- **Status:** "proposed"

There is no `File` kind: a `Blob` field holds every byte value, a few bytes or many GB, and bytes are bytes — Go's hex Blob string is gone. A plaintext `@immutable` Blob has no field block of its own, so for it "field block" means its entry in the `_immutable` block. A value's identity is `{hash, size}`, where `hash` is the BLAKE3 hash of the whole content and `size` its length in bytes (`defra.blob.identity`). A value within the inline limit (`defra.blob.inline`) travels inside its field's block, which carries the bytes and `{hash, size}`; a large one is cut into pieces (`defra.piece`), and its field's block carries the piece list's root beside `{hash, size}`, so the version that names the value names the list it was cut into. The genesis composite block links every field block, Blob fields included, and the document ID is the usual `defra.document.id`, committing to a large value through its field block, which carries `{hash, size}` and the piece-list root (`defra.blob.doc_id`). GraphQL reads a Blob field as the object `{hash size bytes}` (`defra.blob.read`) and writes it as base64 or as the handle of an uploaded value (`defra.blob.write`). Pieces sit below the CRDT layer, so history, merge, replication and access control behave as for any other field: an inline value travels in its field's block, so a peer gets its bytes with the block like any field value and an inline value is always local where its block is (`defra.blob.inline`, `defra.blob.partial.local`); each kept version keeps its own inline bytes because its block does, and they go with the version when it is pruned (`defra.piece.gc.retention`, `defra.retention.prune`). For a Blob field, what is said here replaces the hex form in `go.collection_version.patch.add_field.kind.blob_json`, `go.collection_version.define.scalar_kinds`, `go.collection_version.define.field_type_forms`, `go.collection_version.define.default_values`, `go.mutation.add.default_values`, `go.mutation.field_kinds.other_scalars`, `go.mutation.field_kinds.null_scalars`, `go.mutation.update.basic` and `go.mutation.update.set_null`.

# `defra.blob.identity`: The same bytes give the same `{hash, size}` everywhere

- **Parents:** ["defra.blob"]
- **Scenarios:** ["blob::identity::the_same_bytes_in_two_fields_report_one_pair"]

A value's identity never depends on cutting, on the field's piece sizes or on whether the value is stored inline. The same 307200 bytes uploaded to a field with the default sizes, written as base64 in a mutation, and written to a field declared `@pieces(min: 256, avg: 512, max: 1024)` all read back `{"hash": "<hash>", "size": 307200}`, two nodes report that one pair, and a value shorter than its field's smallest piece reports the same pair it reports once the field's sizes cut it.

# `defra.blob.identity.hash`: A hash is BLAKE3 of the whole content, in a CIDv1

- **Parents:** ["defra.blob.identity"]
- **Scenarios:** ["blob::identity::five_bytes_read_back_as_their_blake3_hash_and_size"]

`hash` is a CIDv1 string with the raw codec `0x55` and the BLAKE3 multihash `0x1e`, hashed over every byte of the value in order. The bytes `hello` hash to `bafkr4i...`, the same string on every node and in every field, and `query { Recording { audio { hash size } } }` over that value answers `{"hash": "bafkr4i...", "size": 5}`. A value holding other bytes has another hash, and no value of another length reports that one.

# `defra.blob.identity.stored`: Inline, cut or cut another way, the pair is the same

- **Parents:** ["defra.blob.identity"]
- **Scenarios:** ["blob::identity::a_cut_value_reports_one_pair_however_it_was_cut", "blob::pieces::equal_large_values_in_fields_cut_differently_report_one_identity"]

The pair a value reads back does not say how the node stored it. A 10-byte value, which is always inline (`defra.blob.inline`), answers `{"hash": "<hash>", "size": 10}`, and a 131072-byte value answers `{"hash": "<hash>", "size": 131072}` whether its field cuts it at the default sizes or at `@pieces(min: 4, avg: 4, max: 4)`, with `bytes` the same in each case: the pieces the default sizes cut are not the 32 pieces of 4096 bytes the other cut makes, and the pair is one.

# `defra.blob.read`: A Blob field reads back as `{hash size bytes}`

- **Parents:** ["defra.blob"]
- **Scenarios:** ["blob::value::a_blob_field_reads_back_as_its_hash_size_and_bytes", "blob::value::a_null_blob_reads_back_as_null", "blob::value::a_blob_field_selected_without_its_members_is_refused", "blob::lens::a_copied_blob_reads_back_with_the_same_identity", "blob::pieces::a_large_value_reads_through_a_related_record_a_group_and_a_view", "blob::read::a_view_reads_the_blob_of_a_related_document", "blob::read::a_whole_document_read_leaves_out_bytes_over_the_cap", "ffi::document::tests::get_answers_a_blob_as_its_hash_size_and_bytes", "ffi::document::tests::get_leaves_out_bytes_over_the_cap", "cli::integration::document_get_blob::document_get_prints_a_blob_and_leaves_out_bytes_over_the_cap", "blob::value::a_blobs_members_may_come_through_fragments", "blob::value::a_renamed_member_of_a_blob_is_refused", "blob::value::a_related_document_with_the_fields_of_a_blob_keeps_its_whole_selection", "blob::value::related_documents_with_the_fields_of_a_blob_keep_their_arguments", "blob::view::a_member_renamed_through_a_views_related_document_is_refused", "blob::group::a_blob_in_a_group_answers_its_own_members", "blob::group::a_blob_in_a_group_without_its_members_is_refused", "blob::related::a_grouped_related_document_with_the_fields_of_a_blob_is_answered", "blob::related::a_blob_in_grouped_related_documents_answers_its_members", "blob::related::a_mutation_answers_the_blob_of_a_related_document", "blob::related::a_mutation_with_a_wrong_blob_selection_writes_nothing"]

A Blob field is never a scalar and never a handle alone: `query { Recording { audio { hash size bytes } } }` answers `{"audio": {"hash": "bafkr4i...", "size": 5, "bytes": "aGVsbG8="}}`. `bytes` is standard base64, padded, of the whole value (`defra.blob.read.cap`, `defra.blob.read.slice`). `local` is always selectable on a Blob field, complete or not, whether the value sits here or elsewhere (`defra.blob.partial.local`), and this shape adds it beside `hash` and `size` rather than making it appear. A document whose field holds no value reads back `"audio": null`, and selecting `hash`, `size`, `bytes` or `local` on that null answers null rather than an error. A read of a whole document by its ID, `GET /api/v0/collections/Recording/document/<docID>`, `defradb client document get` or `defra_document_get`, answers the field as `{hash size bytes}` too, and leaves `bytes` out when the value is over the cap (`defra.blob.read.cap`). This replaces `go.query.inline_array.non-nillable.scalar-required` once the Blob code lands: a `Blob!` value reads back as this object where that requirement has a hex string. A view answers a Blob of the document it reads, or of one related to it, as its source selects it. The members may come through fragments, as on any object: `audio { size ...F }` with `fragment F on Blob { hash }` answers both. A member cannot be renamed yet: `audio { s: size }` fails with `a member of a Blob cannot be renamed. Field: Recording.audio, Alias: s`, and so does a query of a view whose source renames one. The same rules hold wherever a request selects a Blob: in a group, in a related document and in the answer of a mutation, where a wrong selection is refused before anything is written.

# `defra.blob.read.bytes`: `bytes` is base64 of the whole value

- **Parents:** ["defra.blob.read"]
- **Scenarios:** ["blob::read::bytes_alone_is_the_whole_value_in_padded_base64", "blob::read::a_long_value_reads_back_as_its_whole_base64_with_no_line_breaks", "blob::pieces::a_large_value_reads_back_whole_with_its_hash_and_size", "blob::pieces::a_large_value_survives_a_restart"]

Selecting `bytes` on its own returns the whole value, base64, padded, with no line breaks: a 307200-byte value answers a `bytes` string of 409600 characters whose decoded bytes are the value, and the empty value answers `""`. `bytes` is read from the field block that carries an inline value or from the pieces, so the answer holds whatever the node stored, and a field holding no value answers `"bytes": null`.

# `defra.blob.read.cap`: A value over the response cap is a typed refusal

- **Parents:** ["defra.blob.read"]
- **Scenarios:** ["blob::read::a_value_over_the_cap_is_refused_and_hash_and_size_still_answer", "blob::group::a_blob_in_a_group_is_capped", "blob::related::a_blob_of_a_grouped_related_document_is_capped", "blob::read::a_view_refresh_over_the_cap_fails_and_keeps_its_rows"]

No selected `bytes` field answers more than the node's cap of value bytes, 1048576 by default, counted in the value's own bytes and not in its base64 text, so the cap is a limit on one field's answer and not a budget for the whole response: a response selecting two `bytes` fields of 600 KiB each is answered whole, since neither is over the cap. Selecting `bytes` over a value longer than the cap fails with `bytes response size exceeds the cap. Field: Recording.audio, Size: 314572800, Cap: 1048576; read it with bytes(offset:, length:)`, and the failure carries no partial base64. `hash` and `size` are answered in the same response as that refusal, since neither is capped, and a value exactly at the cap is answered whole. Whether a second Blob field in a refused response is answered is not promised: a client reads the refusal and asks again with `bytes(offset:, length:)`. A refresh of a materialized view that caches `bytes` over the cap fails with the same refusal and leaves the rows the view had as they were.

# `defra.blob.read.slice`: `bytes(offset: length:)` reads a slice

- **Parents:** ["defra.blob.read"]
- **Scenarios:** ["blob::value::bytes_reads_only_the_slice_it_names", "blob::value::a_slice_whose_length_passes_the_end_is_served_to_the_end", "blob::value::an_offset_past_the_end_is_refused", "blob::value::a_negative_offset_is_refused", "blob::pieces::a_range_across_pieces_answers_exactly_its_bytes", "blob::read::a_views_slice_is_read_once_and_past_the_end_is_refused"]

`bytes(offset: <byte>, length: <bytes>)` answers the base64 of that slice of the value, caps and all: on a 4 GiB value, `query { Recording { audio { bytes(offset: 1048576, length: 1024) } } }` answers the base64 of bytes 1048576 to 1049599, with no refusal under the cap. `offset` counts from the value's first byte, and a `length` past the value's end is served to the end, as a byte range is. An `offset` at or past `size` fails with `bytes offset is past the end. Field: Recording.audio, Offset: 4294967296, Size: 4294967296`, and a negative `offset` or `length` is refused as `bytes offset must not be negative. Field: Recording.audio, Offset: -1`, or with `length` and `Length` in that place. A `length` of 0 at an offset inside the value answers `""` and reads neither the piece list nor a piece, so it answers even when the list is not on the node. A slice in a view's source query is applied where the view reads its source: the view's Blob is that slice, and a query of the view reads from it, so over the source `audio { bytes(offset: 1, length: 2) }` the view's `audio { bytes }` answers those two bytes. A slice past the value's end refuses the query of a view that is not materialized, and fails a refresh of one that is, which keeps its rows. A view whose source selects neither `bytes` nor `size` holds nothing to read them from, so asking it for `bytes` fails with `bytes are held in pieces and cannot be read here. Field: HashView.audio`.

# `defra.blob.read.version`: A read at an older commit answers the selection

- **Parents:** ["defra.blob.read"]
- **Scenarios:** ["blob::version::an_older_commit_answers_only_what_was_selected", "blob::version::an_older_commit_keeps_the_cap_on_bytes", "blob::version::a_related_document_at_an_older_commit_answers_its_blob", "blob::version::an_older_commit_reads_the_pieces_of_its_own_value", "blob::related::an_older_commit_refuses_a_wrong_blob_selection"]

`query { Recording(cid: "<commit>") { audio { size } } }` answers the value the document held at that commit and only the members selected, `{"audio": {"size": 5}}`, with the slices, the cap and the refusals of a read of the current document. The bytes it answers count toward the memory limit a request may set for its result, and past that it is refused with `query result memory limit exceeded`. The same holds for a Blob field of a related document read at that commit.

# `defra.blob.write`: A write takes base64 or an uploaded `{hash, size}`

- **Parents:** ["defra.blob"]

`mutation { add_Recording(input: {title: "talk", audio: "aGVsbG8="}) { audio { hash size bytes } } }` writes those 5 bytes and answers `{"audio": {"hash": "bafkr4i...", "size": 5, "bytes": "aGVsbG8="}}`, and `mutation { add_Recording(input: {title: "talk", audio: {hash: "bafkr4i...", size: 307200}}) { audio { hash size } } }` writes the uploaded value that hash names. Base64 is how a value up to the node's inline limit is written (`defra.blob.inline`); a longer base64 is accepted all the same and cut into pieces. A write that names a hash must hold it (`defra.blob.write.claim`).

# `defra.blob.write.base64`: A base64 write takes its bytes and refuses invalid base64

- **Parents:** ["defra.blob.write"]
- **Scenarios:** ["blob::value::a_mutation_writes_base64_bytes_and_answers_the_blob_object", "blob::value::base64_that_does_not_decode_is_refused", "blob::write::a_create_answers_the_blob_object_the_query_reads_back", "blob::write::base64_that_does_not_decode_is_refused_and_writes_nothing", "blob::pieces::a_write_answers_the_bytes_of_a_large_value"]

A base64 write takes the decoded bytes as the value: `mutation { add_Recording(input: {title: "talk", audio: "aGVsbG8="}) { audio { hash size bytes } } }` answers `{"audio": {"hash": "bafkr4i...", "size": 5, "bytes": "aGVsbG8="}}`. A write that selects `bytes` answers them for a value held in pieces too, whether it wrote that value or left it as it was. Base64 that does not decode fails with `invalid base64 in Blob value. Field: Recording.audio`.

# `defra.blob.write.update`: A new hash is a normal field update

- **Parents:** ["defra.blob.write"]
- **Scenarios:** ["blob::write::an_update_to_another_value_reads_back_that_value_and_null_leaves_none", "blob::pieces::an_update_from_a_large_value_to_another_reads_the_new_one"]

An update that names another value reads back that value's pair. After `mutation { update_Recording(docID: "bae-<id>", input: {title: "talk", audio: {hash: "<B>", size: 409600}}) { audio { hash size } } }` from `{hash: "<A>", size: 307200}`, the answer is `{"audio": {"hash": "<B>", "size": 409600}}`, `query { Recording { audio { hash size } } }` answers the same pair, and `query { Recording { _version { delta } } }` still holds the commit that named `<A>` and the one that named `<B>`. Setting the field to null leaves no value, and `<A>` stays in the history too. A value change deletes nothing: the pieces `<A>` reaches go only when no version that names them is kept (`defra.piece.gc`).

# `defra.blob.write.claim`: A write names only a value it already holds

- **Parents:** ["defra.blob.write"]
- **Scenarios:** ["blob::upload::a_write_naming_a_value_nobody_uploaded_is_refused", "blob::upload::a_value_another_identity_uploaded_is_refused_until_it_is_uploaded_again", "blob::upload::a_short_uploaded_value_reads_back", "blob::upload::an_uploaded_value_is_encrypted_by_the_write_that_names_it", "blob::claim::a_reader_names_the_value_and_nobody_else_does", "blob::claim::a_revoked_reader_no_longer_names_the_value", "blob::claim::a_signed_create_names_the_value_its_writer_may_read", "blob::claim::an_update_and_an_explicit_transaction_name_the_value", "blob::claim::a_value_stored_another_way_is_cut_again", "blob::claim::a_value_stored_another_way_and_held_in_part_is_refused"]

Pieces are deduplicated in storage, so a hash named by a writer must not become that writer's way to read bytes it may not read. A create or update may name `{hash, size}` only when the writing identity uploaded those bytes on this node in an upload it committed, or can already read a document whose version names that hash. The second branch makes the value the naming document's: a write that names a hash through a document its writer may already read records, for the naming document, the pieces that document names that this node already holds, so a read of the value answers from them without fetching; a piece the node does not hold is fetched by the read that needs it, as for any value (`defra.piece.access.possession`). A field that stores the value differently from the source cannot record the source's pieces, so the write itself re-cuts the plain bytes into the naming field's pieces (`defra.piece.access.encrypted`): a claim re-cuts whenever the naming field's `@pieces` sizes differ from the sizes the source value was cut at, when the naming field is encrypted under the naming document's key and the source is not or under another key, and when the source is encrypted and the naming field is not. A value an upload holds is plain bytes on the node and the upload takes no key (`defra.blob.upload`), so a write that names an uploaded hash into an encrypted field encrypts it in the write with a fresh nonce and is admitted since the upload's bytes are local: an inline value's field block carries those stored bytes, while a larger one is cut into pieces whose stored bytes are the pieces, its field block carrying the piece-list root. The node re-cuts from the plain bytes, which it can read because the writer may read the source document. That re-cut is the one claim that writes pieces; it never fetches for them, since carrying out the re-cut needs the plain bytes: the claim is refused with `cannot claim a value stored differently whose pieces are not local. Hash: <hash>` unless every piece of the source value is on the node already, and a writer that reads the value first holds them and claims it afterwards. The same refusal answers a source whose piece list is not on the node, since only the list tells how the value was cut. A value of at most 65536 bytes has no pieces to share, so only an upload names it by its hash; its writer sends the bytes. A deleted document gives no value, and a write whose source is deleted, purged or no longer readable by the time the write commits is refused like one that never had a source. Those pieces are named by the commit the write makes, so a discarded transaction leaves them named by no kept version and a later sweep removes them (`defra.piece.gc`). The branch is a read of another document followed by a name, and it grants nothing that read did not: a writer that cannot read the document holding the value takes neither branch and is refused below. Any other write fails with `value not held by this writer. Hash: <hash>` and nothing is written, and so does a write that names a hash whose upload's hold has ended and whose pieces a sweep has removed, since the node no longer holds the value (`defra.piece.gc.committed`): identity A uploads a 307200-byte `audio`, commits its hash and adds a `Recording` that names it; identity B, who cannot read A's document, adds a `Recording` of its own naming A's hash and is refused with that error while its document is not created; B uploading the same bytes itself, committing the same hash and then naming it succeeds, and `query { Recording { audio { hash size } } }` answers `{"audio": {"hash": "<hash>", "size": 307200}}` for B's document. B, who may read A's document, naming A's hash in a `Recording` of its own also succeeds, and B's `Range: bytes=0-1023` request over its document answers 206 with those bytes although B uploaded nothing.

# `defra.blob.write.many`: Several values change in one transaction

- **Parents:** ["defra.blob.write"]
- **Scenarios:** []

A write names `{hash, size}` of a value that already exists and writes no piece (`defra.blob.write.claim`), save a claim that re-cuts, whose write carries the pieces the naming field makes and whose commit names them, so one transaction changes the Blob field of several documents, or several Blob fields of one document, and commits all of the changes or none: in one explicit transaction `update_Recording(docID: "<a>", input: {title: "a", audio: {hash: "<A>", size: 307200}})` and `update_Recording(docID: "<b>", input: {title: "b", audio: {hash: "<B>", size: 409600}})` commit together, and afterwards each document answers its own pair. Discarding that transaction leaves both pairs as they were and removes no piece of `<A>` or `<B>` (`defra.piece.gc`); a discarded transaction that staged a re-cutting claim leaves the pieces that claim wrote named by no kept version, and a later sweep removes them. Each document's change is one commit naming a `{hash, size}`, never a piece's bytes (`defra.piece.below_crdt`).

# `defra.blob.doc_id`: A document ID follows the usual rule, and a large value enters it as `{hash, size}`

- **Parents:** ["defra.blob"]
- **Scenarios:** []

A document's ID is `defra.document.id` unchanged: a `bae-` UUIDv5 of the CID of its genesis composite block, as the live builder writes it, signature and all. A Blob field's block carries the value's `{hash, size}` — and its bytes only when the value is inline, at most 65536 plain bytes (`defra.blob.inline`), an encrypted field's block carrying its stored bytes instead — so the ID commits to a large value through its `{hash, size}` and the piece-list root of the list it was cut into (`defra.piece.list.bound`), and no piece is read to derive it. A plaintext `@immutable` Blob has no field block of its own and travels in the document's `_immutable` block, as any `@immutable` field does; an encrypted `@immutable` Blob keeps its own field block. A field's `@pieces` sizes never change (`defra.blob.pieces`), so a value written in the clear is always cut the same way and gives the same field block, piece-list root included, and with the same other fields and the same signing they get the same ID. The same bytes above the inline limit in two fields with different `@pieces` sizes are cut differently, so they have different piece-list roots and different IDs, and a client computing `graph.doc_id()` over a signed create cuts such a value to know that root. An encrypted field writes a fresh nonce with every value (`defra.piece.access.encrypted`), so two writes of the same plaintext above the inline limit give different stored bytes, piece-list roots, field blocks and document IDs, though both report one `{hash, size}`; an inline encrypted value has no piece list, and its field block differs because its stored bytes carry a fresh nonce while its ID follows that block. `defra.document.id.replicated`, `defra.document.id.signature_determinism` and `defra.document.id.client_signed` hold as they are: a peer derives the ID from the genesis block it received, the same key and content give the same ID, and a client that signs a create computes `graph.doc_id()` over the same genesis composite block.

# `defra.blob.inline`: A small value is stored inline in the document

- **Parents:** ["defra.blob"]
- **Scenarios:** ["blob::pieces::a_value_at_the_inline_limit_is_in_its_block_and_one_byte_more_is_not", "blob::pieces::a_value_at_the_inline_limit_and_one_byte_over_read_the_same_way"]

A value of no more than 65536 plain bytes — the node's inline limit, counted on `size` — is always written into its field's block. In a field in the clear that block carries the value's bytes and, in an encrypted field, its stored bytes, the plain bytes with a 12-byte nonce in front and a 16-byte tag behind, at most 65564 bytes (`defra.piece.access.encrypted`); in both cases the block carries the value's `{hash, size}`, whether the write sends the bytes or names an uploaded `{hash, size}` (`defra.piece.gc`); in a field in the clear both writes therefore give the same field block and the same ID (`defra.blob.doc_id`), while an encrypted field writes a fresh nonce with each write, so its two writes report one `{hash, size}` but have different stored bytes, field blocks and IDs. A peer gets the bytes with the block as it gets any field value, and an inline value is always local where its block is. A node that receives or uses a field block carrying an inline value in the clear checks that those bytes hash to the block's `hash` and have the length `size`, and refuses the block otherwise, as it refuses a block whose bytes do not match its CID (`defra.p2p.cid_check`): a field block whose 10 inline bytes are not those of hash `<hash>` of size 10 is refused with `inline Blob bytes do not match the value. Field: Recording.audio, Hash: <hash>, Size: 10` and nothing of it is stored. A node that holds the field's key checks an encrypted inline block the same way over the plain bytes it decrypts, and the plain length is the value's `size`. An update carries the new value's bytes, stored bytes for an encrypted field, in its own block, so each kept version keeps its own bytes. It is never cut, no piece is written, and `GET /api/v0/collections/Recording/document/<docID>/blob/audio/pieces` lists no entry for it. Writing the 10 bytes `0123456789` to a field with the default sizes in the clear answers `{"audio": {"hash": "<hash>", "size": 10, "bytes": "MDEyMzQ1Njc4OQ=="}}` and lists no piece. A longer value is cut (`defra.piece`), and both forms read back through `defra.blob.read` alone, so a client never learns which one it read. A value within that limit is cut into no piece and no list, whichever way it was written: `POST /api/v0/blobs` with `{"collection": "Recording", "field": "audio", "size": 10}`, its part and its commit write no piece and no list, so the piece sweep removes nothing for them (`defra.piece.gc.sweep` answers 200 `{"removed": 0}`), and the 10 bytes wait with the upload, held as a committed upload's pieces are held (`defra.piece.gc.committed`), until a write that names that hash writes them into its field's block, or the upload is aborted or its idle age passes; a base64 write sends the same bytes and names no hash, so it ends no hold.

# `defra.blob.empty`: The empty value has a fixed hash

- **Parents:** ["defra.blob"]
- **Scenarios:** ["blob::value::the_empty_value_has_the_hash_of_no_bytes"]

Writing base64 `""` answers `{"audio": {"hash": "<hash>", "size": 0, "bytes": ""}}`, and that hash is the hash of zero bytes: two nodes report it, and a field whose `@pieces` sizes differ from another field's reports it too, since an empty value has no bytes to cut. No value with bytes reports it, and `GET /api/v0/collections/Recording/document/<docID>/blob/audio/pieces` lists no entry for it.

# `defra.blob.index`: An index on a Blob field holds its hash and size

- **Parents:** ["defra.blob"]
- **Scenarios:** ["blob::index::an_indexed_blob_is_found_by_its_hash_and_size", "blob::index::an_update_moves_the_index_entry_of_a_blob", "blob::index::a_unique_index_on_a_blob_refuses_the_same_bytes", "blob::index::a_json_object_with_the_keys_of_a_blob_is_compared_whole"]

`audio: Blob @index` takes a value of any length: an entry holds the value's hash and size, never its bytes. `filter: {audio: {_eq: {hash: "<hash>", size: 5}}}` and `_in` read only the entries of the values they name, and answer what the same query answers without the index. `@index(unique: true)` refuses a second document with the same bytes: `can not index a doc's field(s) that violates unique index.`

# `defra.blob.old_text`: A Blob stored as text reads as its bytes

- **Parents:** ["defra.blob"]
- **Scenarios:** ["defra_node::integration::old_blob_store::blobs_main_stored_as_text_read_as_their_bytes", "defra_node::integration::old_blob_store::an_index_main_built_on_a_blob_finds_it_by_hash_and_size"]

Before a Blob was named by its hash and size, a node stored it as the text it was given, meant to be hex. Such a value reads as the bytes its hex stands for: a stored `48656c6c6f` answers `{"size": 5, "bytes": "SGVsbG8="}`. That version did not check the text, so one that is not hex reads as the text's own bytes: a stored `not hex!` answers `{"size": 8, "bytes": "bm90IGhleCE="}`. A Blob stored as bytes, or as a list of byte numbers, reads as those bytes. The document keeps its DocID, and its other fields can be updated without writing the Blob again. A change from a peer that still sends text is read the same way. The first open rebuilds every index on a Blob field, so a filter by hash and size finds the old documents too.

# `defra.blob.view`: A view names the members of a Blob it selects

- **Parents:** ["defra.blob"]
- **Scenarios:** ["blob::read::a_view_that_names_a_blob_without_its_members_is_refused", "blob::view::a_view_reads_a_blob_through_a_relation_to_its_own_type", "blob::view::a_patched_view_names_the_members_too", "blob::related::a_view_reads_a_blob_between_two_types_that_each_hold_a_relation", "blob::group::a_view_over_groups_reads_their_blobs", "defra_node::integration::old_blob_store::a_view_main_stored_over_a_blob_answers_its_members"]

A view selects a Blob as a query does, by its members, at any depth: a view over `Recording { title audio { hash size bytes } }` is accepted, and one over `Recording { title audio }` is refused with `Field "audio" of type "Blob" must have a selection of subfields. Did you mean "audio { ... }"?`. Any depth includes a relation to the type itself and a `GROUP`. A patch that gives a view another query is checked the same way. A view stored before a Blob had members could only name the field alone. It keeps working, as if it named `hash size bytes`, and so does such a view that arrives from a peer. The rows an older version kept for a materialized view hold the Blob as its text. They read as that Blob (`defra.blob.old_text`) without a refresh, and a refresh writes them anew with their members.

# `defra.blob.filter`: Filtering and ordering a Blob field

- **Parents:** ["defra.blob"]
- **Status:** "proposed"

A Blob filter compares the value's identity, not its bytes: `_eq` and `_in` take `{hash, size}`, and the operators that would read bytes as text — `_like`, `_ilike`, `_nlike`, `_nilike`, `_gt`, `_geq`, `_lt`, `_leq` — are refused rather than approximated. A Blob field's filter input type is `BlobOperatorBlock`: it carries `_eq`, `_neq`, `_in`, `_nin` and the four text operators, and no range operator at all, which is where it parts company with the `StringOperatorBlock` of a `String` field (`defra.request.schema_descriptions`). This replaces `go.query.simple.filter.equality.eq` (`_eq` on a Blob hex string), `go.query.simple.filter.membership` (`_in` over Blob hex strings), `go.query.simple.filter.pattern.like` (`_like` matching a Blob by its hex form) and `go.query.simple.order.single-field` (ordering by Blob) once the Blob code lands, and it replaces the range-operator divergence `defra.query.filter.input-validation` records for `Blob` fields: a Blob field has no range operator at all, so `_gt`, `_geq`, `_lt` and `_leq` fail input validation as unknown keys rather than comparing two values lexicographically, while the same divergence for `String` fields stays.

# `defra.blob.filter.eq`: `_eq` compares `{hash, size}`

- **Parents:** ["defra.blob.filter"]
- **Scenarios:** ["blob::filter::eq_matches_only_the_document_holding_that_identity"]

`filter: {audio: {_eq: {hash: "<hash>", size: 307200}}}` returns the documents whose Blob field holds exactly that value, and no other: with two `Recording` documents, one holding a 307200-byte value and one holding a 307201-byte value whose first 307200 bytes are the same, only the first is returned. The compared field need not be selected, a document whose field is null never matches, and `_neq` returns the documents that hold another value or none.

# `defra.blob.filter.in`: `_in` lists values by `{hash, size}`

- **Parents:** ["defra.blob.filter"]
- **Scenarios:** ["blob::filter::in_lists_the_identities_and_nin_the_rest"]

`filter: {audio: {_in: [{hash: "<A>", size: 10}, {hash: "<B>", size: 20}]}}` returns the documents holding either value, in the collection's order, and `_nin` returns the documents holding neither. A `{hash, size}` no document holds adds nothing, and a size that does not match the hash it is listed with matches no value.

# `defra.blob.filter.like`: `_like` on a Blob field is refused

- **Parents:** ["defra.blob.filter"]
- **Scenarios:** ["blob::filter::like_and_ilike_on_a_blob_field_are_refused"]

A Blob field has no text form to match and no order to compare, so `query { Recording(filter: {audio: {_like: "%FF99%"}}) { title } }` fails with `_like is not supported on a Blob field. Field: Recording.audio` and returns no document; `_ilike`, `_nlike` and `_nilike` are refused the same way, since the Blob field's input type still takes them and the refusal is what names the field. The four range operators are not on that input type at all, so a filter naming one of them fails the input-validation check `defra.query.filter.input-validation` describes — graphql-go refuses the argument as an invalid value and reports the argument line and the nested line together: `Argument "filter" has invalid value {audio: {_gt: 1}}.` then `In field "audio": In field "_gt": Unknown field.` — rather than reaching a Blob-field message, and nothing runs. A variable in a Blob field's operator block is refused the same way, as `Expected "BlobOperatorBlock", found not an object.` Comparing identity is what a filter on a Blob field does (`defra.blob.filter.eq`).

# `defra.blob.filter.order`: Ordering by a Blob field is refused

- **Parents:** ["defra.blob.filter"]
- **Scenarios:** ["blob::filter::ordering_by_a_blob_field_is_refused_and_a_scalar_orders_as_usual"]

`query { Recording(order: {audio: ASC}) { title } }` fails with `ordering is not supported on a Blob field. Field: Recording.audio` and answers no document, since a value's order among others would come from how it is stored rather than from what it is. The same query ordered by `_docID` or by a scalar field is served as usual.

# `defra.blob.filter.other_field`: A query that reads no bytes reads no piece

- **Parents:** ["defra.blob.filter"]
- **Scenarios:** []

A query that filters or orders by another field of the document and selects neither `bytes` nor a range of a Blob value is answered without reading a piece of that value: on a node that holds a `Recording` document's `{hash, size}` and its piece list but none of its pieces, `query { Recording(filter: {title: {_eq: "talk"}}) { title audio { hash size local } } }` lists the document with `"local": false`, where a range read with no local piece is refused (`defra.blob.partial.offline`). A filter on an indexed field is served by that field's index, and a filter on a Blob field compares its identity (`defra.blob.filter.eq`).

# `defra.blob.upload`: An upload streams its bytes

- **Parents:** ["defra.blob"]
- **Status:** "proposed"

An upload over HTTP takes the value in parts, cuts and hashes the arriving bytes, stores the pieces, and only then makes the one small write that names `{hash, size}`. An upload takes no field key: the bytes it stores are plain, so a write that names an uploaded hash into an encrypted field encrypts it in the write (`defra.blob.write.claim`). At most 256 uploads are open on a node, a committed one no longer counting; one more answers 503 `{"error": "too many uploads are open. Limit: 256"}`.

# `defra.blob.upload.parts`: An upload takes parts and commits the hash

- **Parents:** ["defra.blob.upload"]
- **Scenarios:** ["blob::upload::a_value_uploaded_in_parts_is_named_by_a_write_and_reads_back", "blob::upload::a_part_past_the_size_and_an_early_commit_are_refused"]

A write can name a hash only after that hash exists (`defra.blob.write.claim`), so an upload commits `{hash, size}` before the write that names it. `POST /api/v0/blobs` with `{"collection": "Recording", "field": "audio", "size": 1048576}` answers 201 `{"upload": "<id>", "received": 0}`. Each part is `PATCH /api/v0/blobs/<id>` with a `Content-Range` header and its bytes, answering 200 with how much arrived: `Content-Range: bytes 0-524287/*` answers `{"upload": "<id>", "received": 524288}`, `Content-Range: bytes 524288-1048575/*` answers `{"upload": "<id>", "received": 1048576}`, and `POST /api/v0/blobs/<id>/commit` answers 200 `{"hash": "<hash>", "size": 1048576}`. The parts of an upload end at the size it declared: a part whose bytes reach past `size` answers 400 `{"error": "upload is over its declared size. Upload: <id>, Received: <n>, Size: 1048576"}` and is not stored, so an upload of 1048576 bytes already complete that is sent `Content-Range: bytes 1048576-2097151/*` refuses that part and keeps nothing of it, and the `GET /api/v0/blobs/<id>` that follows still answers 200 `{"upload": "<id>", "received": 1048576, "size": 1048576}`. `add_Recording(input: {title: "talk", audio: {hash: "<hash>", size: 1048576}})` then names it. A commit whose last part has not arrived, over an upload of the same declared 1048576 bytes, answers 400 `{"error": "upload is not complete. Upload: <id>, Received: 524288, Size: 1048576"}` and names nothing. A part that does not start at the byte the upload is at answers 409 `{"error": "part does not start where the upload is. Upload: <id>, Received: <n>, Start: <a>"}`, a second part of the upload arriving while one is still arriving answers 409 `{"error": "another part of the upload is arriving. Upload: <id>"}`, and a body that does not match its `Content-Range`, longer than the range or shorter, answers 400 `{"error": "part does not match its Content-Range. Upload: <id>, Received: <n>"}`, keeping the bytes that came in order. A part is not bound by the HTTP request timeout as a whole, only the wait for each piece of its body is: with a timeout of 30 seconds, a body that sends nothing for that long answers 408 `{"error": "blob upload sent nothing for 30 s"}` and keeps the bytes that came in order. A part without a readable `Content-Range` answers 400 `{"error": "a part needs a Content-Range: bytes <first>-<last>/*"}`. An upload belongs to no transaction, so any of these requests that names one answers 400 `{"error": "blob uploads do not run in a transaction"}`. A page of an allowed origin may send `Content-Range` with its parts.

# `defra.blob.upload.resume`: An interrupted upload resumes and commits once

- **Parents:** ["defra.blob.upload"]
- **Scenarios:** ["blob::upload::an_upload_goes_on_from_the_byte_it_reached_and_commits_once", "blob::upload::another_identity_does_not_see_an_upload"]

An upload whose connection drops after some of its parts are sent resumes from what it sent and commits once, when the last part arrives. `GET /api/v0/blobs/<id>` answers `{"upload": "<id>", "received": 2097152, "size": 3072000}`, a `PATCH` with `Content-Range: bytes 2097152-3071999/*` completes it, and the commit answers its hash. A second `POST /api/v0/blobs/<id>/commit` answers 409 `{"error": "upload already committed. Upload: <id>"}`, and that one hash is named once. Only the identity that began an upload sees it: any other gets the 404 of an unknown upload, `{"error": "upload not found: <id>"}`. Beginning an upload needs the node permission `update-document`, which a create needs too. A restart of the node ends every open upload.

# `defra.blob.upload.memory`: An upload holds one piece in memory

- **Parents:** ["defra.blob.upload"]
- **Scenarios:** []

An upload keeps one piece in memory at a time, so its memory follows the piece and not the size of the value: an upload of a 4 GiB value to a field with the default sizes grows the node's memory by about one piece, not by 4 GiB. `POST /api/v0/blobs` with `{"collection": "Recording", "field": "audio", "size": 4294967296}` answers 201, the value arrives as 512 parts of 8 MiB, each `PATCH /api/v0/blobs/<id>` answers 200 with the bytes received so far and the last answers `{"upload": "<id>", "received": 4294967296}`, and over the whole upload the node's memory grows by less than 16 MiB.

# `defra.blob.upload.stall`: A write stall delays an upload, it does not fail it

- **Parents:** ["defra.blob.upload"]
- **Scenarios:** []

An upload whose writes meet a full write queue waits for it and goes on: the part's answer comes later than usual and is still 200 with the bytes it received, no part answers 5xx, and the upload finishes with its hash. With the queue held full, `PATCH /api/v0/blobs/<id>` of an upload of 1048576 bytes with `Content-Range: bytes 0-1048575/*` answers 200 `{"upload": "<id>", "received": 1048576}` once the queue drains, and the commit after the last part answers 200 `{"hash": "<hash>", "size": 1048576}`.

# `defra.blob.upload.abort`: An aborted upload names no hash

- **Parents:** ["defra.blob.upload"]
- **Scenarios:** ["blob::upload::an_aborted_upload_is_gone"]

`DELETE /api/v0/blobs/<id>` answers 204 and leaves every document as it was, and a `GET /api/v0/blobs/<id>` after it answers 404 `{"error": "upload not found: <id>"}`. An upload with no activity for its idle age ends the same way. The idle age is 60 seconds with no activity on the upload, counted from the last part, commit or resume of it, and bytes still arriving on a part are activity, so a part that takes longer than the idle age to arrive never ends its own upload. An operator sets it in whole seconds with `--blob-upload-idle-age`, `DEFRA_BLOB_UPLOAD_IDLE_AGE` or `blob.upload_idle_age` in the configuration file, with the usual override order; a value of 0 turns the idle end off so only an abort ends an upload. A sweep before the idle age passes removes nothing of the upload, and a later sweep after it removes its pieces and its list. The pieces it stored are named by no kept version and are collected by a later sweep (`defra.piece.gc.aborted`).

# `defra.blob.upload.edit`: An edit over HTTP sends only the bytes that change

- **Parents:** ["defra.blob.upload"]
- **Scenarios:** ["blob::edit::a_part_of_a_value_is_replaced_and_the_new_value_reads_back", "blob::edit::an_edit_names_the_version_it_starts_from", "blob::edit::an_edit_without_its_positions_or_past_the_value_is_refused", "blob::edit::only_who_may_read_the_value_edits_it"]

`POST /api/v0/collections/Recording/document/<docID>/blob/audio/edit?at=500000&resume=500100` with the new bytes as its body makes a new value from the one the document holds: the old bytes before `at`, then the body, then the old bytes from `resume` on (`defra.blob.writer.edit`). It answers 200 `{"hash": "<hash>", "size": <n>}`, the pair the same bytes give when they are uploaded whole. No document changes until the identity that made the edit names that pair in a write (`defra.blob.write.claim`). An empty body cuts the bytes between the two positions out. The `version` query parameter names the commit whose value the edit starts from, as it does for a read (`defra.blob.range.http`).

An edit needs what a read of the value needs and what an upload to the field needs, and is refused as they are. One that leaves out `at` or `resume`, or gives something else than a byte position, answers 400 `{"error": "an edit needs the byte positions at and resume"}`. Positions out of order or past the value's end answer 400 with the message of `defra.blob.writer.edit`: over a 1000-byte value, `at=10&resume=5` answers `{"error": "blob edit out of bounds: bytes 10 to 5 of a value of 1000"}`. An edit that names a transaction answers 400 `{"error": "blob edits do not run in a transaction"}`. An edit is not bound by the HTTP request timeout as a whole, only the wait for each piece of its body is, as for a part (`defra.blob.upload.parts`). A caller that leaves before the answer ends the edit, and the pieces it stored are collected by a later sweep (`defra.piece.gc.aborted`).

# `defra.blob.writer`: The embedded API and the FFI write a Blob through a stream

- **Parents:** ["defra.blob"]
- **Scenarios:** ["blob_writer::a_written_value_is_its_writers_to_name", "blob_stream::a_writer_and_an_upload_name_one_value", "blob_stream::where_a_chunk_ends_changes_nothing", "blob_writer::tests::ten_bytes_in_three_chunks_name_one_value", "blob_writer::tests::a_written_value_is_named_by_a_create"]
- **Scope:** "crate tests, not testo: the writer is a Rust API no testo client calls. `blob_writer::tests` covers the C API."

The embedded Rust API and the C API write a Blob field through a writer that takes the bytes in chunks and answers `{hash, size}` when it ends, and the reader of `defra.blob.range.reader` reads them back. Writing the 10 bytes of `defra.blob.inline` in three chunks through the embedded writer answers the hash `<hash>`, and `POST /api/v0/blobs/<id>/commit` over the same 10 bytes answers the same `<hash>`: for the same bytes, the embedded writer, the FFI writer and an HTTP upload name the same value, so a value an app wrote and the same value uploaded over HTTP are one value a peer serves once. The writer holds one piece of the value at a time, so writing a 4 GiB value in chunks of 1 MiB grows the node's memory by about one piece and not by 4 GiB (`defra.piece.stream`), and where a chunk ends never reaches `{hash, size}`: the same bytes written in other chunks answer the same hash an upload of them commits. The embedded writer is told no size first, and the identity it is opened as is the one whose write may name the value. The C calls are `defra_blob_writer_open`, `defra_blob_writer_write`, `defra_blob_writer_finish` and `defra_blob_writer_close`; writing to or finishing an ID no open writer has is refused as `invalid blob writer ID. WriterID: <id>`, closing one does nothing and succeeds, and a writer another call is using as `blob writer is in use. WriterID: <id>`.

# `defra.blob.writer.edit`: An edit sends only the bytes that change

- **Parents:** ["defra.blob.writer"]
- **Scenarios:** ["blob_edit::a_write_in_the_middle_an_append_and_a_cut_give_the_new_value", "blob_edit::an_edit_stores_only_the_pieces_around_the_change", "blob_edit::an_edit_leaves_the_old_value_to_the_version_that_names_it", "blob_edit::an_edit_of_a_named_version_starts_from_its_value", "blob_edit::an_edit_of_an_encrypted_value_reads_back", "blob_edit::an_edit_grows_a_small_value_past_the_inline_limit", "blob_edit::an_edit_outside_the_value_is_refused", "blob_edit::only_who_may_read_the_document_edits_its_value", "blob_edit::who_may_not_write_documents_edits_nothing", "blob_writer::tests::an_edit_changes_a_part_of_a_stored_value", "blob_writer::tests::an_edit_starts_from_the_version_it_names", "blob_writer::tests::an_edit_outside_the_value_is_refused", "blob_edit::an_edit_of_an_encrypted_value_stores_no_plain_bytes", "blob_edit::the_value_of_an_encrypted_edit_may_be_named_anywhere", "blob_edit::the_value_of_an_encrypted_edit_may_be_named_again_after_a_sweep", "blob_seek::an_edit_fetches_only_the_pieces_it_keeps", "storage::stores::sealed_range::tests::a_value_sealed_in_parts_opens_as_the_whole"]
- **Scope:** "crate tests, not testo: the edit is a Rust and a C API no testo client calls. `blob_writer::tests` covers the C API."

An app that embeds the node makes a new value from the one a document holds without sending the whole of it. An edit opens on a document, a Blob field and two positions, `at` and `resume`. The new value is the old one's bytes before `at`, then the bytes the app writes, then the old one's bytes from `resume` on. So over a 1048576-byte `audio`, writing 100 bytes with `at` 500000 and `resume` 500100 replaces those 100 bytes and the new value is 1048576 bytes long; writing 100 bytes with both at 1048576 appends them, 1048676 bytes; writing nothing with `at` 500000 and `resume` 1048576 cuts the value short to 500000 bytes; and writing 100 bytes with both at 500000 inserts them. When it ends the edit answers `{hash, size}`, and that is the pair the same bytes give when they are uploaded whole (`defra.blob.identity`). The value is then an uploaded one like any other: the identity that made the edit names it in a write (`defra.blob.write.claim`), and until it does, no document changes. An edit may name the commit whose value it starts from, so positions an app took from a value it read still fit that value after another write of the document; without one it starts from the current value. That commit fixes only what the new value is built from. The write that names the new value replaces whatever the field holds by then, as any write of the field does: of two edits opened on one version, the value named last stands and the other edit is lost, with no conflict. The C call is `defra_blob_writer_edit`, which answers the ID of a writer that `defra_blob_writer_write`, `defra_blob_writer_finish` and `defra_blob_writer_close` take like any other.

An edit opens for an identity that may read the document's value and may write a Blob of the collection, and is refused otherwise as the reader or the writer would be. Positions out of order, or past the value's end, are refused before anything is stored: over a 1000-byte value, `at` 10 and `resume` 5 fails with `blob edit out of bounds: bytes 10 to 5 of a value of 1000`. The old value stays as it is, and every document and version that names it keeps reading it.

The new value shares the pieces the change does not touch (`defra.piece.edit`), so replacing 100 bytes in the middle of a 3 MiB value stores a few new pieces and one new list, not 3 MiB. An edit of an encrypted value, or of a small value in an encrypted field, encrypts the new value while it is made, under a key of its own, so no piece ever holds its plain bytes. It shares nothing with the old value and stores all of it, and the write that names it stores it once more under another key. A sweep then removes the edit's own copy, and its writer may still name the value through a document it may read (`defra.blob.write.claim`). An edit reads the parts of the old value it keeps and nothing else, since the new value's hash is over them. Pieces of those parts this node lacks are fetched as a read fetches them (`defra.blob.partial.read`), and the edit fails as that read does when nobody reachable holds them; an edit that keeps nothing asks for nothing.

