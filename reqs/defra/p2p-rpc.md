# `defra.net.p2p_rpc`: A node's API over P2P

- **Parents:** ["defra"]

Every operation of a node's API, administration included, can be run on another node by its peer ID over P2P. The caller's node sends the operation itself, not an HTTP request, on a pinc stream, on a direct connection when one works and through a relay hub otherwise; pinc encrypts it from node to node, so a relay sees only peer IDs and packet lengths. The target runs it as the identity in the request's token and answers on the same stream. One request goes to one target, and nothing is merged across nodes. It works on pinc connections only. Go has no such protocol, so all of `defra.net.p2p_rpc` is Rust-only behaviour.

It lands in parts. The operations served today are GraphQL requests; beginning, committing, discarding and asking the outcome of a transaction; the operations on collections (add, get, patch, set active, truncate, purge documents, exists, delete versions, delete, prune history, list actions), indexes (create, list, delete, and the encrypted ones), lenses (set migration, add, list), views (add, refresh, collect downsample histories), policies (add, list, get, the provider's status), document access (decide, whose documents these are, relationships) and node access control (status, explain, enable, disable, re-enable, relationships, permission sources, collection relationships) and the node's own P2P network (its addresses, peers and sync status, connecting and disconnecting, replicators, P2P collections and documents, and syncing from its peers) and the node itself (its version, schema, options, identity, storage statistics, signed blocks and their verification, batch verification, the dump and a purge); and, on `/defra/rpc-stream/0.1`, GraphQL subscriptions and the event stream. What a requirement says of another operation holds once that operation is served.

# `defra.net.p2p_rpc.same_results`: An operation answers what the target's HTTP API answers

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc::an_operation_fails_as_it_does_over_http", "net::p2p_rpc::a_commit_a_full_disk_stops_keeps_its_code", "net::p2p_rpc_schema::collection_operations_answer_as_http_does", "net::p2p_rpc_schema::index_operations_answer_as_http_does", "net::p2p_rpc_schema::collection_writes_succeed_as_http_does", "net::p2p_rpc_schema::index_writes_succeed_as_http_does", "net::p2p_rpc_schema::lens_and_view_writes_succeed_as_http_does", "net::p2p_rpc_schema::lens_and_view_operations_answer_as_http_does", "net::p2p_rpc_schema::a_refresh_of_one_view_leaves_the_others_as_they_were", "a_conflict_answers_in_one_text_whatever_it_was", "net::p2p_rpc_network::a_peer_reads_a_nodes_network_and_connects_it", "net::p2p_rpc_network::a_peer_chooses_the_collections_and_documents_a_node_follows", "net::p2p_rpc_network::a_peer_makes_a_node_replicate_to_another", "net::p2p_rpc_node::a_peer_reads_what_a_node_reports_of_itself", "net::p2p_rpc_node::a_peer_reads_and_verifies_a_signed_block", "net::p2p_rpc_node::a_peer_verifies_a_batch_signature_as_http_does", "net::p2p_rpc_node::a_peer_asks_a_node_to_purge_as_http_does", "net::p2p_rpc_node::defradb_start_tells_a_peer_its_options_and_purges_for_it", "net::p2p_rpc_access::a_peer_reads_and_adds_policies_as_http_does", "net::p2p_rpc_access::a_peer_shares_its_document_and_takes_it_back", "net::p2p_rpc_access::nobody_takes_an_open_node_by_enabling_its_access_control", "net::p2p_rpc_access::an_owner_runs_node_access_control_from_a_peer", "a_node_without_collection_management_refuses_it_to_peers", "a_peer_manages_collections_only_where_http_would", "a_refused_sync_answers_by_the_kind_of_its_cause", "a_field_has_every_name_it_has_over_http", "a_request_wrong_in_itself_is_refused_before_its_transaction_is_read"]

An operation sent to a peer gives the same results, in the same order, and the same errors as the same operation sent to that peer's HTTP API by the same identity. An error keeps its message, its code, the status HTTP answers with, whether a failed write was `aborted` or is `indeterminate`, and the document access provider's current time (`providerTime`, in Unix seconds). The differences are the ones the requirements below name: who may be served, which tokens are taken, unsigned writes, and limits on size, time and number. Each operation on collections, indexes, lenses, views, access control, the P2P network and the node itself calls the core function the HTTP handler of its route calls, so its answer is the same bytes (an empty body where HTTP sends none) and its refusal the same status, message, code and outcome. A node whose HTTP API does not serve collection management does not serve it to peers either: checking that a collection exists, deleting collections or their versions, pruning history and listing actions are refused with status 503 and `Collection management operations are not enabled.`; `defradb start` serves it, and an embedded node does when its HTTP configuration turns it on. The scenarios send each operation to a node that serves both and compare the two answers, for a success and for a refusal.

# `defra.net.p2p_rpc.protocol`: Two stream protocols, one set of operations

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["a_message_that_is_not_a_call_of_this_version_runs_nothing", "defra_tags_and_the_reserved_prefix_are_refused", "a_call_is_a_stream_only_on_the_stream_protocol", "an_argument_with_a_field_no_operation_has_is_refused", "a_replicator_with_a_field_no_operation_has_is_refused", "a_node_operation_with_a_field_it_does_not_have_is_refused"]

Operations with one answer travel on `/defra/rpc/0.1`; subscriptions, client signing, backup and restore on `/defra/rpc-stream/0.1`. A message on either is a four-byte big-endian length and a CBOR body. The first message is the call: the protocol version, the token, the transaction and the operation. A call of another version is refused with status 400 and `unsupported P2P RPC version <n>: this node speaks version 1`, and one that does not decode, or carries a field a call does not have, with status 400 and `invalid P2P RPC request: <reason>`; neither runs anything. Tags starting with `/defra/rpc/` or `/defra/rpc-stream/` belong to DefraDB: an application that registers one is refused with `is in Defra's reserved /defra/rpc/ namespace`, or `is in Defra's reserved /defra/rpc-stream/ namespace`, in the error `defra.stream_protocols.registration` gives for `/defra-pinc/`, which this adds to.

# `defra.net.p2p_rpc.identity`: A request runs as the identity in its token

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc::a_token_made_for_another_node_is_refused", "a_token_past_its_end_begins_no_transaction"]

The token is the only thing that says who asks. It is a bare token, checked by the rules of `defra.auth` with the target's peer ID as the one audience it answers to. A token without an audience is refused with `auth token is missing the audience claim`, one made for any other audience with `auth token audience does not match the request host`, and an expired or invalid one with the text of `defra.auth.rejected`, before anything runs. A node whose document access control is Vera also takes a caller's Vera delegation, which names that node's worker and deployment instead of an audience, under the rules of `defra.acp.vera_http_delegation`. A BLS12-381 token is refused with `Bls12381 is not supported for identity operations`, as `defra.acp.bls_identity.other_verifiers` says of every surface but HTTP. A valid token's identity is what node access control decides each operation for, and document access control the data. A call has no field for an identity, a signing setting, a document access bypass or the node's authority.

# `defra.net.p2p_rpc.identity.anonymous`: A request without a token stays anonymous

- **Parents:** ["defra.net.p2p_rpc.identity"]
- **Scenarios:** ["net::p2p_rpc::a_call_without_a_token_never_acts_as_the_node"]

This replaces, for the P2P RPC, what `defra.auth.anonymous` says of the P2P surfaces: a request that carries no token is not refused for that. It runs as no identity, never as the target node or as the peer that sent it. With node access control on, it gets what an anonymous HTTP caller gets: an operation it has no permission for answers `not authorized to perform operation. Permission: <permission>`, and it reads only public documents.

# `defra.net.p2p_rpc.serving`: A node serves its API over P2P only under node access control, or in development mode

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc_network::a_nodes_network_needs_its_permissions", "net::p2p_rpc_node::a_nodes_own_operations_need_their_permissions", "net::p2p_rpc::a_node_that_never_set_up_access_control_serves_no_peer", "net::p2p_rpc::disabling_access_control_stops_serving_its_owner_too_until_it_is_on_again", "every_operation_is_refused_while_access_control_is_off", "the_core_refuses_every_operation_by_itself_while_access_control_is_off", "an_identity_without_the_permission_is_refused_by_every_operation_that_needs_one", "a_commit_refused_while_access_control_is_off_says_so_and_that_it_did_not_run", "a_stream_is_refused_while_access_control_is_off", "a_caller_is_refused_before_its_index_is_looked_at"]

A node outside development mode runs an operation for a peer only while node access control is on. While it is off, was never set up or was purged, every operation is refused with status 403 and `the node API is not served over P2P while node access control is off: enable node access control on this node or start it in development mode`, and nothing is read or written. It holds for every operation, those no permission guards included (introspection, beginning, committing and discarding a transaction, the version, a node's identity), and for every identity, the owner of node access control and the node's own identity included. The state is read together with the permission it decides, so switching node access control off never opens the node to a request already on its way, and a write commits only if it is still allowed when it commits. It comes before any other answer the operation has for that state: disabling node access control where it is already off gets this refusal too. Each operation of the collection, index, lens, view, access control, P2P network and node API reads the node-access-control state and its permission itself, in the transaction or read snapshot of its own work (the schema, the storage statistics, the dump and a purge, which change nothing in the store themselves, read them just before it, as over HTTP), so the check does not rest on the one made before the operation is run: the core refuses an operation called with the context of a peer while node access control is off outside development mode, and an identity without the permission an operation's HTTP route asks for is refused over P2P as over HTTP.

# `defra.net.p2p_rpc.serving.enable`: A peer cannot set node access control up

- **Parents:** ["defra.net.p2p_rpc.serving"]
- **Scenarios:** ["net::p2p_rpc_access::nobody_takes_an_open_node_by_enabling_its_access_control", "every_operation_is_refused_while_access_control_is_off", "the_core_refuses_every_operation_by_itself_while_access_control_is_off"]

Outside development mode, enabling node access control where it was never set up, and re-enabling it where it was disabled, are refused over P2P like every other operation (`defra.net.p2p_rpc.serving`), so no peer can make itself the owner of a node. In development mode setting it up is refused too, as over HTTP: with status 503 and `NAC (Node Access Control) is not enabled. Start the server with --node-acp-enable to use this feature.` The operator does it on the node: `--node-acp-owner` at startup, its CLI or its HTTP API.

# `defra.net.p2p_rpc.serving.off_warning`: A node that starts without node access control says its API is not served

- **Parents:** ["defra.net.p2p_rpc.serving"]
- **Scenarios:** ["a_node_says_at_its_start_whom_it_serves", "peerless_node_starts_and_stops_without_warnings"]

A node that starts with P2P, outside development mode, with node access control off or never set up, starts normally and logs the warning `node access control is off: the node API is not served over P2P until it is enabled`.

# `defra.net.p2p_rpc.serving.turns_on`: Enabling node access control turns the API over P2P on

- **Parents:** ["defra.net.p2p_rpc.serving"]
- **Scenarios:** ["net::p2p_rpc::access_control_decides_what_a_peer_may_do"]

Once node access control is enabled on a running node, the next request from a peer is served under it, with no restart. Once it is disabled or purged, outside development mode, the next one is refused as in `defra.net.p2p_rpc.serving`.

# `defra.net.p2p_rpc.serving.development`: Development mode serves peers without node access control, and says so

- **Parents:** ["defra.net.p2p_rpc.serving"]
- **Scenarios:** ["net::p2p_rpc::a_development_node_without_access_control_serves_every_peer", "a_development_node_counts_what_it_serves_without_access_control", "a_node_says_at_its_start_whom_it_serves"]

A node started with P2P in development mode logs the warning `development mode: the node API is served over P2P to every peer without node access control`. It serves every peer while node access control is off, and any of them may have it replicate its documents to a peer, those under document access control included, as its HTTP API does then. None may set it up where it was never set up (`defra.net.p2p_rpc.serving.enable`). Switching it on again where it was disabled still takes what `re-enable-nac` takes: the node's own identity, its owner or a holder of that permission, and anyone else is refused with status 401 and `not authorized to perform operation. Permission: re-enable-nac`. The node counts each request it serves that way in the `defradb.p2p_rpc.unguarded_requests` counter. While node access control is on, it decides requests as any other node does and counts none.

# `defra.net.p2p_rpc.serving.no_probe`: There is no health operation

- **Parents:** ["defra.net.p2p_rpc.serving"]
- **Status:** "proposed"

The API over P2P has no counterpart of `/health-check`: a peer that answers, even with a refusal, is reachable. The version is an ordinary operation under the serving rule, unlike `/api/v0/version` over HTTP, so a peer that may not be served learns nothing about the node.

# `defra.net.p2p_rpc.signing`: The node's key never signs a peer's write

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc::a_signing_node_signs_no_peers_write", "net::p2p_rpc::a_node_in_vera_mode_takes_no_unsigned_write_from_a_peer", "a_node_in_vera_mode_refuses_every_schema_operation_that_writes", "net::p2p_rpc_node::a_peer_verifies_a_batch_signature_as_http_does", "a_peer_s_start_and_sign_batch_leave_the_batch_the_node_collects_untouched"]

A write from a peer is stored without a signature, also on a node that signs the writes of its HTTP clients. A write that asks for one (`enableSigning: true`) is refused with status 400 and `the node does not sign writes received over P2P: sign with your own identity`, and starting or signing a batch with the node's key is refused the same way, so a peer never touches a batch the node's own clients collect. A block names its signer and not its caller, and other nodes trust the signer, so a node's signature on a peer's write would vouch for something the node did not do. A caller who wants its writes signed signs them itself (`defra.net.p2p_rpc.client_sign`). Because a signature is part of a document's first block, a document created over P2P without one has another document ID than the same document created over the HTTP API of a node that signs. On a node in Vera mode, where every block must be signed, a write from a peer that it does not sign itself is refused with status 400 and `this node is in Vera mode and signs every block it writes: sign with your own identity`; an operation client signing does not take cannot be run on such a node over P2P. The access control, P2P network and node operations write no block of their own, so such a node serves them.

# `defra.net.p2p_rpc.access`: Access control is administered from a peer

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc_access::a_peer_reads_and_adds_policies_as_http_does", "net::p2p_rpc_access::a_peer_shares_its_document_and_takes_it_back", "net::p2p_rpc_access::a_shared_document_in_a_transaction_is_shared_once_it_commits", "net::p2p_rpc_access::several_relationships_and_their_deletion_follow_their_transaction", "net::p2p_rpc_access::nobody_takes_an_open_node_by_enabling_its_access_control", "net::p2p_rpc_access::an_owner_runs_node_access_control_from_a_peer", "net::p2p_rpc_access::a_grant_in_a_transaction_holds_once_it_commits", "net::p2p_rpc_access::a_policy_and_a_relationship_need_the_nodes_permission", "an_operation_that_uses_the_network_does_not_run_on_a_database_worker"]

A peer adds, lists and reads policies, shares a document and takes it back, asks who may do what, and runs node access control, each with the permission and the answer of the HTTP route. A relationship added in a transaction holds once the transaction commits and leaves nothing when it is discarded. Asking which documents are the caller's and changing a permission source need a transaction, and without one are refused with status 400 and `x-defradb-tx is required`. Enabling node access control where it is on changes nothing, its owner included; where it was disabled it is refused, and where it was never set up it is refused whatever the mode, so no caller takes an open node by asking first.

# `defra.net.p2p_rpc.network`: A node's P2P network is managed from a peer

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc_network::a_peer_reads_a_nodes_network_and_connects_it", "net::p2p_rpc_network::a_peer_chooses_the_collections_and_documents_a_node_follows", "net::p2p_rpc_network::a_peer_makes_a_node_replicate_to_another", "net::p2p_rpc_network::a_nodes_network_needs_its_permissions", "operations_that_cannot_be_bound_to_a_caller_serve_no_peer", "a_node_reads_the_sync_timeout_its_client_sends", "an_operation_that_uses_the_network_does_not_run_on_a_database_worker"]

A peer reads a node's addresses, its connected peers, its sync status and what it knows of one peer; connects it to a peer and disconnects it; lists, adds and deletes its replicators, P2P collections and P2P documents; and has it sync documents, collection versions and a branchable collection from its own peers. Each takes the node permission and gives the answer of the HTTP route. The permission is the caller's: the node's own identity never stands in for it. None has a form in a transaction. A caller that has the node disconnect the caller's own node may lose the answer, and the addresses after it stay connected.

# `defra.net.p2p_rpc.node`: A node's own operations are run from a peer

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc_node::a_peer_reads_what_a_node_reports_of_itself", "net::p2p_rpc_node::a_peer_reads_and_verifies_a_signed_block", "net::p2p_rpc_node::a_peer_verifies_a_batch_signature_as_http_does", "net::p2p_rpc_node::a_peer_asks_a_node_to_purge_as_http_does", "net::p2p_rpc_node::defradb_start_tells_a_peer_its_options_and_purges_for_it", "net::p2p_rpc_node::a_nodes_own_operations_need_their_permissions", "net::p2p_rpc_node::a_node_operation_names_no_transaction", "a_peer_is_told_what_the_node_reports_of_itself_over_http", "an_operation_that_uses_the_network_does_not_run_on_a_database_worker", "a_peer_s_purge_is_refused_in_the_order_http_refuses_it", "a_peer_s_scan_is_refused_while_another_surface_s_runs", "a_peer_s_start_and_sign_batch_leave_the_batch_the_node_collects_untouched", "only_a_purge_may_write_and_no_node_operation_writes_blocks_or_manages_collections", "a_node_operation_with_a_field_it_does_not_have_is_refused"]

A peer asks a node for its version, its schema, its options, its identity, its storage statistics, a signed block and the check of a block's signature, the check of a batch signature, the dump of its store, and a purge. Each gives the answer of the HTTP route and takes the permission it takes: the schema `get-collection`, the statistics and the dump `read-document`, a block and its signature check `verify-signature`, a purge `get-collection` and `update-document`, in that order, and then, outside development mode, a refusal with status 403 and `operation not permitted whilst development mode is disabled. Operation: Purge`. The schema answers its text, and the signature check and the purge answer nothing. A node without options says `node options not available` with status 404, and one without an identity answers `null`. A purge is also refused with status 503 and `Collection management operations are not enabled.` where collection management is off, and with status 501 where the embedding application gave no purge handler; one that is accepted only asks for the wipe, which the application does once the node stops serving. Storage statistics are scanned by one request at a time, whichever surface asks: a second one is refused with status 503 and `a storage statistics scan is already running`. Starting and signing a batch are refused (`defra.net.p2p_rpc.signing`). A batch that carries a field the call does not have is refused (`defra.net.p2p_rpc.protocol`). None has a form in a transaction. A peer's purge is the one of them that cannot be told again when its answer is lost, so it is not sent twice.

# `defra.net.p2p_rpc.client_sign`: A peer signs its own writes on the request's stream

- **Parents:** ["defra.net.p2p_rpc.signing"]
- **Status:** "proposed"

A caller sends a write to sign on `/defra/rpc-stream/0.1`. The target sends the digests of the blocks to sign, wave by wave, and the caller answers each wave with its signatures on the same stream; the stream is the session, so there is no session ID another peer could use. The session takes the writes and the keys the HTTP signing session takes, stores the same blocks, and like it lasts until the token expires, at most 90 seconds. A caller without a token is refused with status 401 and `client signing requires an authenticated DID`. A signature by a key other than the caller's refuses the write with status 400, a stream that ends before the caller's last signatures arrived writes nothing, and a commit made while node access control is off, outside development mode, is refused as in `defra.net.p2p_rpc.serving`.

# `defra.net.p2p_rpc.message_size`: One message is at most 16 MiB

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc::a_result_larger_than_a_message_arrives_whole"]

A message larger than 16777216 bytes is refused by the node that would send it, with `P2P RPC message too large: <n> bytes, at most 16777216` (status 413 when it is the target or forwards a request), and a node that receives the length of one resets the stream without reading it. A larger result is sent in pieces and arrives whole; a backup is read and written in pieces, never held whole. A result whose stream was cut before its end is an error, never a shorter result.

# `defra.net.p2p_rpc.limits`: Streams are bounded per peer, in all and in time

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["calls_are_bounded_per_peer_and_in_all_and_a_place_comes_back", "a_call_past_a_peers_places_is_told_the_peer_is_busy", "a_call_ends_at_its_deadline", "a_call_has_the_http_timeout_within_a_day", "streams_are_bounded_apart_from_calls", "leaving_a_stream_frees_its_place_and_calls_have_their_own", "net::p2p_rpc::a_peer_holds_sixteen_streams_and_can_still_call"]

A node serves at most 32 calls and 16 long-lived streams of one peer at a time, and at most 1024 of each from all peers together. The two are counted apart, so a peer holding all its subscriptions can still make calls. A stream past a bound is reset before anything runs, is counted in `defradb.p2p_rpc.refused_streams`, and the caller's own node answers it `peer <peer ID> is busy: too many open requests` (status 503 when it forwards a request). A stream past a bound does not wait for a place. The place of a stream is free again once it ends, however it ends. A call has the node's HTTP request timeout to finish, 300 seconds on a node without an HTTP server, and 24 hours when that timeout is longer or is 0, which means none; a long-lived stream has 24 hours.

# `defra.net.p2p_rpc.lost_answer`: A request without an answer is not sent again

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc::a_write_whose_answer_is_lost_is_not_sent_again", "a_write_the_peer_took_and_did_not_answer_is_sent_once", "a_call_without_an_answer_says_what_became_of_a_write", "a_cut_stream_rules_a_write_out_only_when_nothing_ran", "a_node_that_stops_ends_the_calls_still_running", "an_operation_whose_caller_leaves_runs_to_its_end"]

A write whose stream is cut commits whole or leaves nothing, and one that committed stands, whether or not its answer reaches the caller. An operation on collections, indexes, lenses, views or access control that started runs to its end, with what follows its commit, also when its caller leaves. An access control operation that asks a remote document access provider, an operation on the P2P network, and a node operation that reads no more of the store than its permission, run on the network side, as over HTTP, and stop where their caller's call ends; what a sync started runs on, as over HTTP: the requests for a branchable collection it sent to peers, and a sync of collection versions. A caller whose stream ends without an answer gets from its own node `no answer from peer <peer ID>: <reason>` (status 504 when it forwards a request), with the outcome `indeterminate` for a write, or `aborted` when the request never reached what would run it, and its node does not send the operation again by itself. A node that stops takes no further call: it refuses one with status 503 and `node is shutting down`, or `node is starting` when it does not serve yet, with the outcome `aborted` for a write, and stops the calls still running after 30 seconds.

# `defra.net.p2p_rpc.transactions`: A peer uses only the transactions it opened

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["net::p2p_rpc::a_peer_uses_only_the_transactions_it_opened", "net::p2p_rpc::a_transaction_opened_on_the_node_is_out_of_its_owners_reach_over_p2p", "net::p2p_rpc_schema::an_operation_runs_in_the_transaction_it_names_or_refuses_one", "net::p2p_rpc_access::a_shared_document_in_a_transaction_is_shared_once_it_commits", "net::p2p_rpc_access::several_relationships_and_their_deletion_follow_their_transaction", "net::p2p_rpc_access::a_grant_in_a_transaction_holds_once_it_commits", "net::p2p_rpc_node::a_node_operation_names_no_transaction", "an_operation_without_a_transaction_form_refuses_one"]

A transaction opened over P2P belongs to the identity that opened it, or, without an identity, to the peer that did. The same identity may use it from another peer. Any other caller that names it, to commit or discard it too, gets what a transaction that does not exist gets over HTTP: `transaction not found`, and the outcome `unknown` when it asks for the transaction's outcome. Transactions opened over P2P and those opened on the node itself (its HTTP API, its embedding application) are apart, even under one identity: neither side reaches the other's. An operation in a transaction is authorized in that transaction, and one that fails leaves the transaction as it was before it. A list of relationships is as many operations: the first one refused ends the call and leaves those before it in the transaction, or committed without one, as over HTTP. An operation that has no transaction form refuses a call that names one with status 400 and `<operation> cannot run in a transaction`. Over P2P those without a transaction form are checking that a collection exists, deleting collection versions, deleting collections, truncating a collection, listing actions and collecting downsample histories, which refuse with `checking a collection cannot run in a transaction`, `deleting collection versions cannot run in a transaction`, `deleting collections cannot run in a transaction`, `truncating a collection cannot run in a transaction`, `listing actions cannot run in a transaction` and `collecting downsample histories cannot run in a transaction`; a history prune is refused by the core with `history prune cannot run in a transaction`, as over HTTP. The access control operations without a transaction form (policies, the provider's status, deciding, asking for and listing relationships, and node access control itself with its node relationships) refuse with `this access control operation cannot run in a transaction`, those on the P2P network with `this P2P network operation cannot run in a transaction`, and those of the node itself with `this node operation cannot run in a transaction`, or `storage statistics do not run in a transaction` for the statistics. This is the one place a P2P answer differs from the HTTP one: over HTTP a truncate that names a transaction applies at once when it has no filter and is refused when it has one, and the other routes ignore the transaction header.

# `defra.net.p2p_rpc.transactions.bounded`: Transactions opened over P2P are bounded and end by themselves

- **Parents:** ["defra.net.p2p_rpc.transactions"]
- **Scenarios:** ["net::p2p_rpc::a_peer_opens_thirty_two_transactions_whoever_it_acts_as", "a_peer_past_its_open_transactions_is_told_as_over_http"]

One peer has at most 32 transactions open on a node, whatever identities it uses, and all peers together at most 1024. Beginning one more is refused with status 400 and `too many open transactions over P2P: at most 32 per peer and 1024 in all`, and counted in `defradb.p2p_rpc.refused_transactions`. A transaction counts from before it opens until it ends; one whose commit was put off and that stays open still counts, and one that failed to open, or whose caller left before it was told the ID, does not. The peer that opened a transaction is the one it counts against, also while the same identity uses it from another peer. A transaction opened over P2P that nobody uses for 600 seconds is discarded at the next look, which the node takes every 60 seconds, on every node with P2P, also one without an HTTP server. One opened without an identity is discarded as soon as its peer has no connection left, because nobody else can use it. The outcomes kept for transactions opened over P2P have a bound of their own: a peer that opens and ends any number of them makes the node forget none of the outcomes of the node's own transactions. The embedding application's own transactions are neither counted nor discarded by this.

# `defra.net.p2p_rpc.subscription`: A subscription over P2P delivers what it does over HTTP

- **Parents:** ["defra.net.p2p_rpc"]
- **Scenarios:** ["a_call_without_an_answer_says_what_became_of_a_write", "net::p2p_rpc::a_subscription_delivers_each_change_in_commit_order_with_the_content_of_http", "net::p2p_rpc::the_event_stream_delivers_updates_and_nothing_a_filter_leaves_out", "a_subscription_says_it_is_open_and_delivers_a_change_as_http_does", "a_read_that_is_dropped_halfway_loses_nothing", "a_stream_that_ends_with_an_error_still_says_it_is_complete", "a_subscription_whose_query_is_invalid_is_refused_with_its_reason", "an_empty_operation_name_is_none_and_a_mutation_is_no_subscription", "a_large_item_arrives_whole_and_a_loss_is_said_before_the_end", "a_node_that_stops_before_a_stream_is_open_refuses_it"]

A GraphQL subscription and the event stream run on `/defra/rpc-stream/0.1`. The target says that the subscription is open, then sends each result when its change commits, in the order and with the content the HTTP stream has. When a GraphQL subscription lost changes, it says that the caller must read again, and ends. A subscription whose query is invalid is refused with the error the query itself has, and never opens. It ends every subscription it closes by saying that it is complete, and stops when the caller stops reading. A node that stops ends its open subscriptions this way, and refuses a new one as it refuses a call.

# `defra.net.p2p_rpc.subscription.authorization`: A subscription ends when its caller may no longer be served

- **Parents:** ["defra.net.p2p_rpc.subscription"]
- **Scenarios:** ["net::p2p_rpc::a_subscription_is_refused_while_access_control_is_off", "net::p2p_rpc::a_subscription_ends_when_access_control_is_disabled", "net::p2p_rpc::a_reader_without_access_to_a_document_gets_nothing_about_it", "a_quiet_stream_ends_when_its_token_expires", "a_quiet_stream_ends_when_access_control_is_disabled_or_off_and_on_again", "a_quiet_stream_ends_when_access_control_is_purged", "a_stream_ends_when_access_control_is_on_again_by_the_time_it_looks", "a_stream_ends_with_the_error_of_its_tokens_end_and_never_before", "the_wait_for_a_tokens_end_counts_the_fraction_of_the_second", "whoever_looks_after_the_news_of_a_disable_sees_it", "an_event_stream_needs_the_permission_of_its_events", "a_disable_dropped_after_its_commit_is_still_told", "a_purge_dropped_after_its_commit_is_still_told", "an_owner_cancelled_while_its_commit_is_in_flight_still_sends_its_events", "the_old_snapshot_is_gone_before_anyone_is_told", "a_stream_that_ends_before_it_is_open_is_refused_with_its_reason", "a_query_that_meets_the_tokens_end_ends_the_stream_with_it", "a_node_event_is_not_shown_once_the_token_expired"]

A subscription ends with the error `auth token has expired` when its token expires, and with the refusal of `defra.net.p2p_rpc.serving` when node access control is disabled or purged outside development mode, also when no change comes along, and also when node access control is on again by then. Each result, and each event of the event stream, is checked against the caller's node permissions and document access in the state it is read from, so nothing that is read after a permission or an access was revoked is sent. One event carries no such data: `replicator-completed` is sent as an empty object to a caller that may not list replicators, also after a permission was revoked, as over HTTP.

# `defra.net.p2p_rpc.forwarding`: A node sends a request on to a peer when asked

- **Parents:** ["defra.net.p2p_rpc"]
- **Status:** "proposed"

A request to a node's HTTP API with the header `x-defradb-peer: <peer ID>` is run on that peer, with the token in `x-defradb-peer-authorization: Bearer <token>`, and answered as the peer's HTTP API would. The request's own `Authorization` header is never sent to the peer: without `x-defradb-peer-authorization` the request reaches it without a token. The node first checks its own caller, named by `Authorization`, for `connect-p2p-peer`, on every route, also one that needs no permission when run on the node itself: without it the request is refused with `not authorized to perform operation. Permission: connect-p2p-peer`, and nothing is sent. A peer ID that does not parse is refused with status 400 and `invalid peer ID in x-defradb-peer: <value>`, and the node's own peer ID with status 400 and `x-defradb-peer names this node: send the request without it`. A peer that cannot be reached answers status 502 and `could not reach peer <peer ID>: <reason>`, and one that does not know the protocol status 502 and `peer <peer ID> does not serve its API over P2P`. A busy peer (`defra.net.p2p_rpc.limits`) answers status 503, and one that gave no answer (`defra.net.p2p_rpc.lost_answer`) status 504, each with its text. A node without P2P answers status 503 and `P2P is not enabled on this node`. `/health-check` with the header is refused with status 400 and `/health-check cannot be run on a peer`.

# `defra.net.p2p_rpc.forwarding.relay`: A peer with no direct path is reached through a relay hub

- **Parents:** ["defra.net.p2p_rpc.forwarding"]

When two nodes cannot reach each other directly but both name a relay hub, a request reaches the target through the hub by the target's peer ID alone, and its answer comes back the same way.

# `defra.net.p2p_rpc.cli`: Every client command can run on a peer

- **Parents:** ["defra.net.p2p_rpc.forwarding"]
- **Status:** "proposed"

`defradb client <command> --peer <peer ID>` runs the command on that peer through the node the client talks to. The client makes two tokens from its identity: one for the node it talks to, and one whose audience is the peer ID. The command prints what it prints when run against the peer directly.

# `defra.net.p2p_rpc.embedded`: An embedding application runs operations on a peer

- **Parents:** ["defra.net.p2p_rpc"]
- **Status:** "proposed"

A Rust or C application that embeds a node gets, from the node, a client for a peer ID that has the operations the node itself has. No local permission is checked: the application is the local node's operator. The peer decides the request as for any other caller, by the token the application gives.

# `defra.net.p2p_rpc.manage_removed`: The P2P management channel is gone

- **Parents:** ["defra.net.p2p_rpc"]
- **Status:** "proposed"

`POST /api/v0/p2p/manage` and `POST /api/v0/p2p/manage/query` answer 404, `defradb client p2p manage` is not a command, and a stream a peer opens with the tag `/defra-pinc/manage/0.1` or `/defra-pinc/manage-query/0.1` is reset with code 2. A peer's replicators, P2P collections, P2P documents and connections are managed with the ordinary operations, run on that peer. This replaces what `defra.auth`, `defra.auth.anonymous` and `defra.acp.bls_identity.other_verifiers` say of the management channel and its actor token, and the whole of `defra.net.management_channel`, which holds until then.
