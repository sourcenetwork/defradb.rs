# `defra.document.id`: A document's ID is known before it commits

- **Parents:** ["defra.document"]

A document's ID is `bae-` and a UUIDv5 of the CID of its genesis composite block. That block carries the creator's signature when the create is signed, and its links are the CIDs of the field blocks, each signed in turn. So whoever builds or verifies a signed create knows its ID before it commits, and no path gives the committed document a different one. There are two exceptions. Backup import is one, below. The other is the store upgrade that runs on open: it maps a legacy document whose stored ID is not its genesis's ID to the genesis's ID, and keeps the old ID as an alias. A document created under the current derivation already has its genesis's ID, so the upgrade leaves it alone.

An offline Regolith checkpoint (`defra.backup.checkpoint`) preserves the original stored IDs and genesis blocks when moving a current-format Rust datastore.

# `defra.document.id.node_signed`: A node-signed create commits the ID it returned

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["txn::signed_doc_id::a_node_signed_create_in_a_txn_commits_the_id_it_returned_ed25519", "txn::signed_doc_id::a_node_signed_create_in_a_txn_commits_the_id_it_returned_secp256k1", "txn::signed_doc_id::an_autocommit_node_signed_create_stores_the_id_it_returned"]

On a node started with signing on, a create made inside an explicit transaction returns a `_docID` before the commit. After the commit, a query in a new request returns the document under that same `_docID`. A create made in autocommit is stored under the `_docID` its response names. This holds through every client.

# `defra.document.id.client_signed`: A client-signed create commits the precomputed ID or is refused

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["signature::client_signed::a_client_signed_create_commits_the_precomputed_id", "signature::client_signed::a_client_signed_create_is_queryable_under_the_precomputed_id"]

A client that signs a create itself, over the graph it built from its own trusted schema and document (`ClientCreateSignatures`), knows the document's ID before it sends anything: `graph.doc_id()`. Embedded (`VerifiedClientCreate` staged with `execute_verified_create_in_txn`) and over rust-http (`client_signed::execute`), the create either commits a document whose `_docID` is `graph.doc_id()` or is refused; it never commits another ID. Over rust-http, the guarantee is the client's: it refuses a signing wave outside its approved graph (`server requested a block outside the approved graph`) and a success that names a different ID (`server returned a different document ID`). The server's websocket signer verifies each signature against the session key and compares no ID. go-http and cli have no client-signed create.

# `defra.document.id.client_signed_batch`: A client-signed array create returns the precomputed IDs in input order

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["signature::client_session::array_create_returns_precomputed_ids_in_input_order", "signature::client_session::array_create_refuses_reordered_returned_ids"]

The Rust HTTP client approves each document against its trusted schema and compares the entire ordered list of returned unaliased `_docID` values to the precomputed list. A different length, value or order is refused with `server returned a different document ID`.

# `defra.document.id.replicated`: A peer shows the creator's ID

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["signature::doc_id_determinism::a_peer_shows_the_creators_doc_id", "signature::peer::doc_signature_with_peers_an_different_key_types_should_sync"]

A signed document replicated to a peer is stored there under the `_docID` the creator's node returned, whichever key type signed it: the peer derives it from the genesis block it received.

# `defra.document.id.signature_determinism`: Same key and content give the same ID

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["signature::doc_id_determinism::the_same_key_and_content_give_the_same_doc_id_ed25519", "signature::doc_id_determinism::the_same_key_and_content_give_the_same_doc_id_secp256k1", "signature::doc_id_determinism::the_same_key_and_content_give_the_same_doc_id_hybrid", "signature::doc_id_determinism::a_different_key_gives_a_different_doc_id", "signature::doc_id_determinism::a_different_hybrid_key_gives_a_different_doc_id"]

Ed25519, Secp256k1 (RFC 6979) and Ed25519 + ML-DSA-65 signatures are deterministic: two nodes with the same signing key that create the same document in the same collection return the same `_docID`. A different key gives a different `_docID`, because the signature block names its public key. Secp256r1 signs only remotely or in the Secure Enclave, with randomized ECDSA, and BLS through Orbis is not tested; neither is covered here.

# `defra.document.id.collision`: A create whose ID is stored is refused with Go's text

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["mutation::add::signed_duplicate::a_secp256k1_signed_duplicate_create_is_refused_with_go_text", "mutation::add::signed_duplicate::a_client_signed_duplicate_create_is_refused"]

A signed create whose genesis block gives an ID that is already stored is refused with `a document with the given ID already exists. DocID: <id>`, and nothing is written. When the stored document has been deleted, it is refused with `a document with the given ID has been deleted. DocID: <id>`, and the document stays deleted. A client-signed create of a document that is already stored is refused the same way.

# `defra.document.id.collision_code`: The collision refusals carry stable codes

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["mutation::add::signed_duplicate::a_node_signed_duplicate_create_is_refused_with_its_code", "mutation::add::signed_duplicate::a_request_duplicate_create_is_refused_with_its_code", "mutation::add::signed_duplicate::a_deleted_document_created_again_is_refused_as_deleted", "mutation::add::signed_duplicate::an_upsert_on_a_deleted_document_is_refused_as_deleted"]

The two refusals of `defra.document.id.collision` carry a code beside Go's text: `DOCUMENT_ALREADY_EXISTS` for `a document with the given ID already exists. DocID: <id>`, and `DOCUMENT_DELETED` for `a document with the given ID has been deleted. DocID: <id>`. In-process, the GraphQL error's `extensions.code` and the documents API's error code carry it; over rust-http, the GraphQL error's `extensions.code` and the REST error body's `code` field (`{"error": "<text>", "code": "<code>"}`). The REST status is 409 for an existing document and 400 for a deleted one. The text is the same through all four clients; cli prints the text alone, as Go's CLI does, and a Go node sends no code.

# `defra.document.id.import_alias`: Backup import re-creates documents under new IDs

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["backup::simple::import_alias::an_imported_document_gets_a_new_id_and_its_file_id_resolves_to_it"]

An exception to `defra.document.id`, and a stopgap until an ID-preserving migration replaces it. Importing a backup creates each document again, as a new create on the importing node, so it gets the ID of its new genesis block. That ID is new unless the importing node rebuilds the same genesis: the same signing key with a signer that ignores its nonce (or no signing at all), the same collection version and the same field values give the file's `_docID` back. A different key, a nonce-dependent signer, another collection version or other values give a new ID. The `_docID` the file names, when it differs, is kept as an alias: a query filtered on it returns the imported document, which reports its new `_docID`.

# `defra.document.block_priority_reserved`: A reserved block priority is refused

- **Parents:** ["defra.document"]
- **Scenarios:** ["net::sync::fetch_slots::a_reserved_priority_push_is_refused_before_fetch", "net::sync::fetch_slots::a_reserved_priority_push_precedes_cid_verification", "p2p::sync::manager::process::pushlog::tests::a_reserved_head_does_not_evict_expired_pending_work", "p2p::sync::coordinator::event_handler::pushlog::tests::a_reserved_priority_is_a_permanent_arrival_refusal", "p2p::sync::manager::process::pushlog::tests::a_reserved_priority_head_is_refused_before_storage", "db::merge::merge_handler::collection::history_control_tests::a_reserved_link_priority_is_judged_before_any_sibling_merges", "db::merge::merge_handler::collection::history_control_tests::an_unreadable_link_does_not_mask_a_reserved_sibling", "db::merge::merge_handler::collection::history_control_tests::a_reserved_field_priority_is_judged_before_any_sibling_merges", "db::merge::merge_handler::collection::history_control_tests::a_reserved_composite_root_is_refused_before_identity_deferral", "db::merge::merge_handler::collection::history_control_tests::a_paged_reserved_ancestor_precedes_its_missing_parent", "db::merge::merge_handler::collection::history_control_tests::a_reserved_field_fails_before_a_missing_link_and_on_standalone_delivery", "db::merge::merge_handler::collection::history_control_tests::a_reserved_collection_root_and_a_reserved_composite_ancestor_are_not_applied", "db::merge::chunk_embedding_switch::late_replacement_rejects_reserved_fields_and_commits_the_valid_chunk_with_its_retry_marker", "db::merge::collection_block_links::a_reserved_composite_ancestor_in_a_parent_collection_refuses_the_root", "db::block::builder_write_priority_tests::legacy_exhausted_head_refuses_an_update_and_keeps_its_heads", "db::merge::merge_handler::collection::history_control_tests::another_node_can_replay_the_last_writable_successor"]

The receiving node refuses the reserved priority when it judges a collection, composite, or field delta. For a decoded, not-yet-merged pushed head, this refusal precedes pending-DAG capacity checks, expiry, CID verification, storage and dependency fetches. The sender receives `block priority u64::MAX has no successor` without a retry hint, even when the claimed CID does not match the bytes.

Before merging sibling documents from a collection block, the node checks direct links and their linked field blocks that can be read and decoded. A reserved priority found in those blocks refuses that collection block.

Local updates use checked successor arithmetic and never emit the reserved priority. When a head has no usable successor, the update is refused and the existing heads are unchanged. Refusing the reserved encoding does not guarantee that every admitted priority has a successor.

The internal merge refusal is typed; this does not specify a client error message or code.

# `defra.document.collection_link_recovery`: A partial collection ancestor can finish on redelivery

- **Parents:** ["defra.document"]
- **Scenarios:** ["collection_link_recovery::redelivery_completes_an_ancestor_without_replacing_the_root", "db::merge::collection_block_links::the_batch_walk_leaves_an_incomplete_ancestor_mergeable", "db::merge::collection_block_links::an_applied_document_needs_no_field_to_install_a_later_collection_head", "db::merge::merge_handler::collection::history_control_tests::an_unreadable_field_requires_an_applied_composite", "db::merge::merge_handler::collection::history_control_tests::an_unreadable_link_does_not_allow_a_sibling_commit", "db::merge::merge_handler::collection::history_control_tests::an_unreadable_field_blocks_a_standalone_sibling_before_commit", "db::merge::merge_handler::collection::history_control_tests::a_missing_field_blocks_a_standalone_sibling_before_commit", "db::merge::merge_handler::collection::history_control_tests::stale_publication_after_a_sibling_commit_keeps_the_original_collection_head"]

A missing or unreadable document link or required field leaves a collection frame incomplete. A decode failure is not a missing read. A document published in the same batch or before a restart does not need its fields again. The collection head transaction checks publication at the exact composite CID and priority. Ownership or a handled replacement alone is insufficient. Every readable field is still checked for reserved priority.

An incomplete root waits for redelivery. An incomplete ancestor may merge its complete documents without recording its own head or preventing the root from advancing. Once the missing blocks arrive the ancestor can finish without displacing the newer root.
