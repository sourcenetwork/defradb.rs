# `defra.node.identity.absent`: An identity-less Rust node returns null

- **Parents:** ["go.node.identity"]
- **Scenarios:** ["node::identity::a_node_without_an_identity_returns_null"]

A Rust node configured without any node identity returns JSON `null` from `GET /api/v0/node/identity` and `client node-identity`, and the in-process client observes the same absence. It does not return an object whose identity fields are null or invent an identity. A node that has an identity still returns its DID and public key as `go.node.identity` describes. This covers Rust's optional identity; Go's ordinary node configuration always creates an identity.

# `defra.node.p2p_application_topics`: An embedder publishes and subscribes to application P2P topics

- **Parents:** ["defra"]
- **Scenarios:** ["net::application_topics::a_listed_publisher_reaches_the_subscriber_with_its_identity", "net::application_topics::a_peer_off_the_allow_list_is_refused_and_counted", "net::application_topics::a_full_subscription_keeps_64_messages_and_counts_the_rest", "net::application_topics::names_and_payloads_over_the_limits_are_refused_and_not_sent", "net::application_topics::a_revoked_publishers_later_messages_are_not_delivered", "net::application_topics::a_node_without_pinc_refuses_application_topics", "net::application_topics::a_held_subscription_ends_when_its_node_shuts_down"]
- **Scope:** "in-process client only: application topics are a Rust embedder API on `Node`, with no HTTP, CLI, FFI or Go surface"

An embedder running the pinc transport can call `Node::subscribe_p2p_topic` and `Node::publish_p2p_topic` with an application topic name such as `station/up`. These are methods of the embedded `Node` only; no HTTP route, CLI command or C API reaches them. The name must be non-empty and must not start, end, or repeat `/`, otherwise the call fails with `invalid request: application topic name must be non-empty and must not start, end, or repeat '/'`, and it is at most 244 bytes, so that its wire topic fits pinc's 255 bytes, otherwise the call fails with `invalid request: application topic name is <size> bytes, over the 244 byte limit`. The wire topic is always `/defra-app/<name>`.

Every subscription names who may publish to it: a list of pinc peer ids, or any peer the node admits (`P2pTopicPublishers::AnyAdmittedPeer`), which is never the default, so an open topic is a choice the embedder makes. An empty list admits no peer, so only the node's own publishes, which it does not receive, are on it. A peer id that is not one fails the subscription with `invalid request: application topic publisher <id> is not a pinc peer id: <reason>`. The receiving node checks each message's publisher, the pinc identity whose signature pinc verified, against the subscription's list before the message reaches the subscription; a message from a peer the list does not name is dropped and counted (`P2pTopicSubscription::refused_publishers`). A topic is therefore an access boundary only as far as its subscriptions' lists make it one.

An application payload is at most one pinc topic message, 65,536 bytes (`Node::max_p2p_topic_payload()`); a larger payload fails with `invalid request: application topic payload is <size> bytes, over the 65536 byte limit` and is not sent. A subscriber receives each message with the application topic name, the publisher's pinc peer id, and the original bytes. A subscription holds 64 undelivered messages; a message for a full subscription is dropped and counted (`P2pTopicSubscription::dropped_full`). Dropping a subscription removes it from the node, which then stays joined to the pinc topic. When the node shuts down, every subscription an embedder still holds returns the messages it already holds and then ends (`recv` returns `None`), and a new subscription is refused. The end is final: once `recv` has returned `None`, it and `try_recv` return nothing more, and the receiver is closed so a delivery under way at the shutdown cannot queue another message for it; such an offer is dropped, uncounted. The race needs a registry snapshot held across `close`, which no testo action can schedule, so the unit test `a_message_queued_after_the_end_is_not_handed_over` covers it. pinc drops a message whose publisher this node revoked (`deny_p2p_peer`) before the node sees it; a message pinc handed over before the revocation is still delivered. Application messages share the node's admission lane for P2P events with replication. These operations require pinc and fail with `application topics require the pinc transport` on a node with no P2P.

# `defra.node.query_timeout`: The query timeout bounds every step of a GraphQL request

- **Parents:** ["defra"]

A node stops a GraphQL request, a query or a mutation, when one of its steps runs longer than the node's query timeout. The steps are preparing a mutation's inputs, such as waiting on an embedding provider, and each attempt at running the request: the limit starts over for each, so a request of several steps can take longer than the limit in all. When an attempt ends because it needs a remote input, the limit does not bound fetching that input. The limit is 30 seconds unless the node sets another: `api.query_timeout` in a CLI node's config (`--query-timeout` on `defradb start`), `NodeBuilder::with_query_timeout` on an embedded Rust node, or `query_timeout_secs` in the C API's `DefraNodeInitOptions`. A zero value turns it off on the CLI and the builder; in the C options zero keeps the default and a negative value turns it off, because an all-zero struct is the default node. A browser (WASM) node keeps no limit.

# `defra.node.query_timeout.names_the_setting`: A request stopped at the limit names the setting that lifts it

- **Parents:** ["defra.node.query_timeout"]
- **Scenarios:** ["node::query_timeout::a_write_past_the_query_timeout_names_the_setting_to_raise"]

A request with a step that runs past the limit fails, and its error says what to change: `query execution timed out after <n> seconds; raise or turn off the node's query timeout: api.query_timeout in its config, with_query_timeout on its NodeBuilder, or query_timeout_secs in its C options`, with `1 second` when the limit is one second. The text names every surface's setting because the node cannot tell which one its caller uses. A mutation stopped before its commit was handed to the transaction's owner writes nothing. One stopped after that can still land: its commit goes on after the request failed, so a client reads before it sends the write again.

# `defra.node.query_timeout.ffi`: A C host sets the query timeout in its node options

- **Parents:** ["defra.node.query_timeout"]
- **Scenarios:** ["node::tests::a_write_past_the_hosts_query_timeout_is_stopped"]

`query_timeout_secs` in `DefraNodeInitOptions` sets the limit in seconds: `0` keeps the default of 30 seconds, a positive value is the limit, and a negative value turns it off. On a node opened with `query_timeout_secs` 1, a mutation whose embedding provider never answers fails with the text of `defra.node.query_timeout.names_the_setting`, stores nothing, and leaves the node reading and writing as before.

# `defra.write_validator`: An embedder's validator of local writes

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::upsert::write_validator::a_write_validator_refuses_an_upsert_that_would_add", "mutation::upsert::write_validator::a_write_validator_refuses_an_upsert_that_would_update", "mutation::upsert::write_validator::a_write_validator_keeps_the_nodes_read_validator"]

An embedder may give a node a `query::access_hooks::WriteValidator` (`AccessHooks::with_write_validator`), asked `validate_write` for every local `add`, `update`, `upsert` and `delete` mutation a client sends, before ACP checks and before any block is built. `Err(message)` refuses the mutation with that message; `Ok(())` lets it run. An `upsert` is asked with both its `add` and its `update` input, whether its filter matches a document (the update arm) or not (the add arm), so a refusal blocks either arm and nothing is written. `truncate` collects no document inputs; it is asked with its effective filter instead (`defra.write_validator.truncate`). This embedding hook is Rust-specific; it changes no Go wire format.

# `defra.write_validator.once`: The validator is asked once per mutation

- **Parents:** ["defra.write_validator"]
- **Scenarios:** ["write_validation_once::a_write_validator_is_asked_once_per_mutation"]

An autocommit `add`, `update` (by DocID or by filter) or `delete` asks the write validator once, while the request is prepared, and runs with that approval: its first attempt finds the answer and does not end asking for it again. This holds per mutation: a request of several, such as two `add_Note`, or an `update_Note` and an `add_Note` the validator refuses, asks once for each. A refusal is asked once too and fails the mutation with the validator's message, such as `a note needs a body`. The validator is asked again only when the attempt's question differs from the one preparation asked: an update of a document created earlier in the same request (preparation does not know that document's ID yet, so the attempt asks with it), other target documents, or another collection version.

# `defra.node_options.rejected_attempt`: Rejected scoped retry I/O runs the supplied abort work

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["backends::regolith::retry::retry_read_tests::scoped_io_return_aborts_with_a_retained_iterator_and_commits_after_drop"]
- **Scope:** "Native test in crates/engine/storage/src/backends/regolith/retry.rs: Testo cannot hold a view across the return of scoped retry I/O or register native transaction callbacks."

A rejected return dispatches each synchronous and asynchronous abort callback once. It neither commits nor runs commit callbacks. A retained iterator still gives `retry transaction still has retained views or iterators`. Dropping it before the return allows the attempt to commit.
# `defra.write_validator.truncate`: Truncate validation

- **Parents:** ["defra.write_validator"]
- **Scenarios:** ["node::truncate_validator::truncate_validator_refusal_preserves_rows", "node::truncate_validator::truncate_validator_acceptance_preserves_selection", "node::truncate_validator::truncate_without_validator_preserves_selection", "node::truncate_validator::truncate_explain_does_not_ask_validator", "node::truncate_validator::truncate_validator_receives_exact_effective_filter"]

Truncate asks the validator once, after rejecting mixed operations and explicit
transactions, and before calling the collection truncator. The `WriteRequest`
names the collection version, caller identity and `Truncate` kind. Its
`truncate_filter` is the effective filter, including the intersection of `docID`
and `filter`, or `None` for the whole collection. Document IDs and all mutation
input maps are empty: truncate does not enumerate documents for this hook.
An acceptance preserves existing NAC, DAC, filter, alias and boolean-result
behavior; it does not grant permission. A refusal removes nothing.
For example, a validator returning `Err("truncate refused by application")`
returns a GraphQL error containing `truncate refused by application`, with all
documents still queryable.
Preparation asks the validator on the caller, outside database workers. The
approval is reused only for the exact identity, collection version and effective
filter, so a changed selection cannot reuse another truncate's approval.
An execute-explain request reports `truncate mutations cannot be explained`
without asking the validator or calling the truncator.

# `defra.peer_read_validator`: An embedder decides which documents a peer may receive

- **Parents:** ["defra"]

An embedder may give a node a `db::peer_read::PeerReadValidator`
(`AccessHooks::with_peer_read_validator`, re-exported from `defra_node`),
asked `may_receive` for the answers it covers: each document of a doc sync
reply, each block of a CAR reply, each answer about a large value's pieces,
and a collection commit, which names no
document (`doc_id: None`). It is not asked about what this node pushes on its
own, to a replicator or on a topic, an encrypted-search artifact query, or a
key request: those keep the answers they have. The request carries
the peer id the transport proves and never one a request names, the
collection's id and name, the document id if there is one, and a read-only
view of this node's copy of the document, read from one snapshot taken for
the check and dropped after it; the validator may await while deciding, and
nothing it decides is kept beyond the reply, so a peer that loses access gets
nothing from the next reply on. Each document is asked about once per reply.
An old document id this node still maps to a document is resolved to that
document's canonical id before the validator is asked (`.old_id`). The check
only narrows: it runs after every existing
check and vetoes a document, a block, a rooted CAR grant, a replicator
registration and `AccessMode::Open`, and it never grants what another
check refuses. A validator has 10 seconds for one question and one reply
spends at most 20 seconds on the validator's questions, and the node's own
work does not count. A question that has not been answered in its time counts
as a refusal, and the peer is answered as
for a refused document. Once the reply's budget is spent, the rest of what the
validator governs is refused without asking; a collection it does not govern
is served whatever was spent. The retry asks in smaller requests
(`defra.net.sync.retry_parts`), so it gets further than the one before. With no
validator installed nothing changes, and a collection its `governs` returns
false for is served as before. A refused peer sees exactly what it sees when
it asks this node for a document the node never held: the call itself
succeeds and the document does not arrive. This embedding hook is
Rust-specific; it changes no Go wire format.

# `defra.peer_read_validator.doc_sync`: A refused document does not arrive by doc sync

- **Parents:** ["defra.peer_read_validator"]
- **Scenarios:** ["net::peer_read_validator::a_refused_document_answers_as_one_the_node_never_held", "net::peer_read_validator::a_value_taken_away_keeps_the_update_from_arriving"]

A peer that asks for a document the validator refuses does not receive it
by doc sync: the sync call itself succeeds, answers the peer as this node
answers for a document it never held, and the document does not arrive,
while a document the peer may receive arrives. Document sync and the block
requests that follow it are two separate checks, so a block only a refused
document holds is refused too; a block it shares with a document the peer
may receive is served (`.shared_block`).

# `defra.peer_read_validator.ungoverned`: A collection the validator does not govern syncs as before

- **Parents:** ["defra.peer_read_validator"]
- **Scenarios:** ["net::peer_read_validator::an_ungoverned_collection_syncs_as_before"]

A collection the validator's `governs` returns false for is served exactly
as if no validator were installed, however the validator answers other
collections.

# `defra.peer_read_validator.car`: A refused document's block does not arrive by CAR request

- **Parents:** ["defra.peer_read_validator"]
- **Scope:** "a crate test, not testo: the stub gate and stub owners in `crates/database/p2p/tests/unit/peer_read_gate.rs` (`a_trusted_peer_is_not_served_a_block_of_a_governed_collection`, `a_rooted_grant_drops_a_refused_documents_block_and_keeps_an_allowed_one`, `a_block_two_documents_share_is_served_while_one_may_receive_it`) cover the rule, and `crates/surfaces/p2p-adapter/tests/pinc_peer.rs` (`a_refused_documents_head_block_is_missing_from_a_car_reply`) asks through the transport with the real gate, because no testo client can ask a node for a block by its id"

A peer that asks this node for a block by its id receives none of the
blocks only a document the validator refuses holds, whether or not it holds
a rooted grant for the block, and receives the blocks of a document the
peer may receive; a block shared with a document the peer may receive is
served (`.shared_block`). A block of a governed collection whose document
cannot be found here is refused.

# `defra.peer_read_validator.piece`: A refused document's large value does not arrive

- **Parents:** ["defra.peer_read_validator"]
- **Scenarios:** ["blob::peers::a_value_the_app_refuses_does_not_arrive", "pieces::server_tests::the_app_may_refuse_a_full_replicator", "pieces::server_tests::the_app_grants_nothing_the_node_refuses", "pieces::server_tests::nothing_is_served_before_the_node_knows_the_apps_check"]

A peer that asks for the pieces of a document's large value is answered
only while the validator lets it receive that document. It is asked for
every request, after this node's own access check, and for a full
replicator too, whose requests that check never refuses. A refused peer
gets the answer it gets for a document this node never held, so its read
ends with `not available offline`, and the pieces it already fetched stay
readable there.

# `defra.peer_read_validator.shared_block`: A shared block is served with an allowed document

- **Parents:** ["defra.peer_read_validator"]
- **Scenarios:** ["net::peer_read_validator::a_refused_document_answers_as_one_the_node_never_held"]

A block that several documents share is served to a peer that may receive
at least one of those documents, and refused when it may receive none of
them.

# `defra.peer_read_validator.collection_commit`: A collection commit is asked with no document

- **Parents:** ["defra.peer_read_validator"]
- **Scope:** "a crate test, not testo: the stub validator in `crates/database/p2p/tests/unit/peer_read_gate.rs` (`a_collection_commit_is_asked_with_no_document_and_a_refusal_drops_its_heads`) records what it was asked, and no testo client can inspect the request a validator receives"

A collection commit names no document, so the validator is asked for it
with `doc_id: None`, and a refusal drops the heads the peer would
otherwise be sent, so the reply looks to the peer as a collection this
node does not hold. A collection definition names no document either: its
block is served as before, and the validator is not asked about it.

# `defra.peer_read_validator.reply_budget`: One reply spends at most 20 seconds on the validator

- **Parents:** ["defra.peer_read_validator"]
- **Scope:** "a crate test, not testo: the silent gate and the counting gate in `crates/database/p2p/tests/unit/peer_read_gate.rs` (`one_reply_budget_refuses_every_document_a_silent_gate_is_asked_about`, `one_reply_budget_refuses_every_car_block_a_silent_gate_is_asked_about`, `each_document_of_a_reply_is_asked_about_once`, `an_ungoverned_collection_is_served_after_the_budget_is_spent`, `a_budget_spent_on_followers_fails_the_reply`) and the real gate in `crates/surfaces/p2p-adapter/src/peer_read_gate_chunk_tests.rs` (`thirty_chunks_of_one_parent_cost_one_question`, `the_gates_own_work_does_not_spend_the_reply`) shortens the reply through `SyncCoordinator::peer_read_reply_limit` and `DbPeerReadGate::with_limit`, and no testo client can hold a validator silent or replace the gate"

A reply spends at most 20 seconds on the validator's questions; the node's own
work does not count. Each document is asked about once per reply, and a chunk
as its parent, so the chunks of one document cost one question. A question not
answered when that time is used up is a refusal, and the rest of what the
validator governs is refused without asking it. A collection it does not govern
is served whatever was spent. A document sync reply that runs out of time while
it judges which documents follow another fails as a whole rather than send a
short list.

# `defra.peer_read_validator.chunk`: A chunk is judged by its parent document

- **Parents:** ["defra.peer_read_validator"]
- **Scope:** "a crate test, not testo: `crates/surfaces/p2p-adapter/src/peer_read_gate_chunk_tests.rs` stores a chunk whose parent has not merged, which no testo client can do"

The validator is never asked about a chunk collection or a chunk. A chunk
collection is governed when its parent collection is, and a chunk of it is
asked about as the parent documents it was cut from: it is served when the
peer may receive at least one of them. A chunk none of whose parents has
merged here is refused, and so is a chunk whose parent collection this node
does not have.

# `defra.peer_read_validator.failure`: A validator that fails refuses

- **Parents:** ["defra.peer_read_validator"]
- **Scope:** "a crate test, not testo: the stub validators in `crates/surfaces/p2p-adapter/src/peer_read_gate.rs` panic, never answer or meet a failed lookup, which no testo client can cause"

A validator that returns an error, panics or does not answer in time refuses
what it was asked about. With a validator installed, a collection this node
does not know and a lookup that fails are refused too. This holds for a
database opened without a worker pool as well. The peer sees an ordinary
refusal; the reason is only in this node's debug log.

# `defra.peer_read_validator.install`: The validator is installed once, before the peer starts

- **Parents:** ["defra.peer_read_validator"]
- **Scope:** "a crate test, not testo: `crates/database/db/tests/database/db.rs` calls `DB::set_peer_read_validator`, which no testo client offers"

`DB::set_peer_read_validator` succeeds once, before a peer starts over the
database. A second call, or a call after the peer started, fails with
`install the peer-read validator before the peer starts`. A refused install
changes nothing: what was installed before stays, and a late one leaves nothing
installed.

# `defra.peer_read_validator.old_id`: An old document id is judged by its current one

- **Parents:** ["defra.peer_read_validator"]
- **Scope:** "a crate test, not testo: `crates/surfaces/p2p-adapter/src/peer_read_gate.rs` plants a document id alias, which no testo client can write"

An old document id this node still maps to a document is resolved to that
document's canonical id before the validator is asked, so one document is
asked about under one id; an id the node does not map is asked as sent.

# `defra.node_options`: Options every node entry point takes

- **Parents:** ["defra"]

Node options an embedder (`NodeBuilder`), a C caller (`NodeInitOptions`) and `defradb start` set the same way, read by the node itself rather than by one of its surfaces.

# `defra.node.start.go_datastore`: A Go DefraDB datastore is refused at start with what to do

- **Parents:** ["go.node"]
- **Scenarios:** ["node::go_datastore::a_go_badger_datastore_is_refused_with_what_to_do", "crates/entry-points/cli/tests/integration/go_datastore.rs::the_binary_refuses_a_go_datastore_before_start_and_storage_stats"]

A node whose data directory holds the Badger datastore Go DefraDB writes there (a `MANIFEST` that starts with Badger's magic text `Bdgr`, or a `KEYREGISTRY` file), as a rootdir Go DefraDB created does, does not start. It fails before the storage engine opens the directory, so nothing in it changes, with `` the data directory '<path>' holds a Badger datastore written by Go DefraDB, which defradb.rs cannot read; stop the Go node, convert its root directory to a block backup with `defradb-convert <go-root> -o <file.car>`, start this node on an empty data directory (another --rootdir or datastore.path), and import that backup with `defradb client backup import <file.car>` ``. The conversion carries the collections with the documents, so starting on an empty directory and importing the converted backup needs no schema step.

`defradb start --rootdir <go rootdir>` opens `config.data_path()` in its own process, and `defradb storage stats` opens it read-only; `crates/entry-points/cli/tests/integration/go_datastore.rs` runs the binary for both commands against a rootdir whose `data` folder holds Badger's `MANIFEST` header: it asserts the non-zero exit, the message above on stderr, and that the folder still holds only that `MANIFEST` with its bytes unchanged.

# `defra.node_options.development`: Development mode is a node option

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["node::development::a_node_is_not_in_development_mode_by_default", "node_settings_tests::development_mode_is_off_unless_the_caller_turns_it_on"]

Development mode is off unless the node is started with it: `NodeBuilder::with_development(true)`, the C option `enable_development = 1`, or `defradb start --development`, which feeds the same node option. The database reads it, so every client meets the same answer: the embedded node, its HTTP API, the CLI and FFI. A node out of development mode refuses a dump, a purge, a backup export or import, a store backup (the last three when node access control is off: `defra.backup.car.access`, `defra.backup.store.access`), a lens module named by a file path on its disk, and a node access control purge; a client's own `--development` flag changes none of that. `defra_node_options` reports it as `EnableDevelopment`, `false` by default.

# `defra.node_options.development.dump`: Only a development node serves the dump

- **Parents:** ["defra.node_options.development"]
- **Scenarios:** ["node::development::a_development_node_serves_the_dump", "node::development::a_node_is_not_in_development_mode_by_default", "node_settings_tests::print_dump_logs_the_stores_keys", "node_settings_tests::a_node_out_of_development_mode_refuses_the_dump"]

A node in development mode lists its store's keys on `dump` (`GET /api/v0/debug/dump`, `defradb client dump`, `defra_print_dump`). A node out of development mode refuses it on every client with `dump is only available in development mode` (HTTP status 403). `defradb server-dump`, which reads a data directory no node serves, is not refused.

This is an intentional divergence from Go, whose `PrintDump` is served on any node: Go only writes the store to its own log, while this dump hands the store's keys to the caller. testo cannot show it under go-http, because a Go node's dump returns no lines to the caller (`debug.dump` is an unsupported op on a Go node), so it is recorded here rather than in `.github/testo/divergences.txt`.

# `defra.node_options.timer_dispatch`: Dispatch time counts toward a worker delay

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["pool::tests::time_queued_before_timer_dispatch_counts_against_the_limit"]
- **Scope:** "Native tests in crates/foundation/workers/src/pool/tests.rs: Testo cannot advance a pool's manual clock while holding its timer queue."

A delay counts from submission on the selected pool clock, including time spent in the queue. For a ten-microsecond timeout first polled at tick 100, servicing the timer at 104 leaves six ticks. Servicing it at 112 times out pending work without another clock advance. This applies on a worker and when an external caller uses that pool.

# `defra.node_options.development.purge`: Only a development node purges its database

- **Parents:** ["defra.node_options.development"]

A purge (`POST /api/v0/purge`, `defradb client purge --force`, `Node::purge_as`) is refused on a node out of development mode; `defra.store_purge.dev_mode` says how, and that the node's own option decides whichever way the purge is asked for. A node in development mode still needs a purge handler (`NodeBuilder::with_purge_handler`) to wipe its store and restart; without one it refuses the purge in either mode, `defra.store_purge.no_handler` says how.

# `defra.node_options.development.lens_path`: Only a development node reads a lens module from a file

- **Parents:** ["defra.node_options.development"]
- **Scenarios:** ["node::development::a_development_node_reads_a_lens_module_from_a_file", "node::development::a_node_out_of_development_mode_refuses_a_lens_module_from_a_file"]

A lens (adding a lens, setting a migration, a collection patch's migration) whose module names a file path is read from the node's disk only in development mode. Out of development mode it fails on every client with `file path not allowed: a lens module is read from a file path only in development mode; use inline module bytes instead`, and no lens is added. A module given as inline bytes is taken in either mode.

# `defra.node_options.development.nac_purge`: Only a development node purges its node access control

- **Parents:** ["defra.node_options.development"]
- **Scenarios:** ["node_settings_tests::purging_node_access_control_resets_it", "node_settings_tests::a_node_out_of_development_mode_keeps_its_node_access_control"]
- **Scope:** "FFI only: `defra_acp_nac_purge` is the one surface that purges node access control, and testo has no FFI client"

An admin's node access control purge (`defra_acp_nac_purge`, Go's `PurgeNACState`) on a node in development mode resets node access control to `not configured`. On a node out of development mode it fails with `NAC purge is only allowed in dev mode` and node access control stays `enabled`. This holds for an embedded node (`NodeBuilder`, FFI) and `defradb start` alike.

# `defra.node_options.nac_owner`: A node started with a node ACP owner is owned by that DID

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["node::node_acp_owner::a_node_started_with_a_node_acp_owner_is_owned_by_that_did", "node::node_acp_owner::a_node_started_without_a_node_acp_owner_runs_without_node_acp", "node_settings_tests::a_node_acp_owner_owns_node_access_control_without_its_key_on_the_node", "commands::start::server_acp::nac_tests::the_owner_flag_owns_nac_from_its_first_setup_on"]

`defradb start --node-acp-owner <did>` (config `acp.node_owner`), the C option `node_acp_owner` and `NodeBuilder::with_node_acp_owner(<did>)` turn node ACP on at startup, owned by `<did>`, with no private key for it on the node: naming an owner enables node ACP without `--node-acp-enable` (or `enable_node_acp`), and it takes precedence over `--identity` as the owner. The owner reads status `enabled` and adds a node ACP relationship; another identity adding one fails with `not authorized to perform operation. Permission: add-nac-relation`. A value that is not a DID fails startup with `node ACP owner "<value>" is not a DID: <reason>`. A node started with neither an owner nor `--node-acp-enable` runs without node ACP: its status is `not configured`.

# `defra.node_options.nac_owner.first_setup`: The node ACP owner is set only the first time

- **Parents:** ["defra.node_options.nac_owner"]
- **Scenarios:** ["node::node_acp_owner::a_restart_naming_another_owner_keeps_the_first", "commands::start::server_acp::nac_tests::the_owner_flag_owns_nac_from_its_first_setup_on"]

The owner is recorded only when node ACP is first set up on the store. A later start naming another owner still starts, keeps the first owner and logs the warning `node ACP keeps the owner it was first set up with; the owner given at startup is ignored`: the first owner still adds a node ACP relationship, and the newly named one adding one fails with `not authorized to perform operation. Permission: add-nac-relation`.

# `defra.node_options.key_fallback`: One fallback selection uses one set of eligible peers

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["pool::routing::tests::one_key_selection_reads_each_available_peer_once"]
- **Scope:** "Native test in crates/foundation/workers/src/pool/routing.rs: Testo cannot change worker health between the observations made by one routing decision."

While the keyed owner is stuck, a routing decision selects a same-node peer from the workers it observed healthy. It does not return the stuck owner because an ordinal vanished between counting and selection. An unchanged candidate list gives the same key the same fallback; no eligible peer leaves it on the owner.
# `defra.node_options.genesis_readers`: A C host names, per collection, the genesis field that grants a reader

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["genesis_reader_tests::a_genesis_reader_option_needs_a_node_identity", "genesis_reader_tests::a_genesis_reader_option_starts_with_an_identity", "genesis_reader_tests::a_malformed_genesis_reader_option_is_refused", "genesis_reader_tests::a_replica_grants_the_reader_its_genesis_names", "genesis_reader_tests::a_replica_whose_identity_is_a_remote_signer_grants_the_reader_its_genesis_names"]
- **Scope:** "C API only: a Rust host installs a `DocumentMutationProjector` instead (`NodeBuilder::with_document_projector`), and `defradb start` takes no such option"

`genesis_readers` in `DefraNodeInitOptions` is a comma-separated list of `Collection=field` pairs, such as `"Notes=addressee,Records=reader"`. For a collection it names, the field holds the DID a document's genesis grants the `reader` relation, so the field must be declared `@immutable`. A node grants that reader when it first registers a replicated document whose genesis names the node's own DID: the document carries its own initial reader across the network. The node's own DID is its identity at the merge: after `defra_node_set_identity` gives the node another identity, a document registered from then on grants the new identity and not the old one, and after it clears the identity, nobody; a grant already made stays. A node never grants another node's DID, and the creating node grants nothing under the local document access provider. Only a collection the option names registers a replicated document on the replica: there the genesis signer owns it and nobody but the owner and the granted reader reads it. Without the option, a replica leaves a replicated document unregistered, which the local provider reads as public, as in Go. An empty value installs nothing. Anything else that is not exactly one `Collection=field` pair fails the node's start with a message starting `genesis readers: ` — a missing `=`, an empty side, an extra `=`, a name with whitespace in it, or a collection named twice (`genesis readers: collection "Notes" is named twice`).

The configured reader is the node's identity, so the node needs one it keeps: `identity_ptr` names it, signing need not be enabled, and the identity's key may stay on the host with a remote signer. With signing turned off and no `identity_ptr`, the node refuses to start with `genesis_readers needs a node identity this node keeps: signing is disabled and identity_ptr is unset, so no document can name this node`.

# `defra.node_options.compiled_queries`: A node compiles the queries it runs

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["node::compiled_queries::a_query_answers_the_same_with_compiled_queries_off", "node::compiled_queries::a_node_reports_the_queries_it_compiled"]

A node compiles the queries it runs and keeps the compiled form, so a query of a shape it has already seen costs less. Compiling changes no answer: the rows, their order, their field values and every error are the same on a node with compiled queries on and on one with them off, for every query, including one the node does not compile. Compiled queries are on unless the node is started without them: `NodeBuilder::with_compiled_queries(false)`, `api.compiled_queries: false` in the config file, or `defradb start --no-compiled-queries`. Queries that differ only in the values they compare against share one compiled form. `Node::compiled_query_stats` reports how many queries a compiled form answered, how many of those it answered from a remembered request, how many query shapes the node prepared for the first time, how many it compiled to machine code, and how many it read back from disk; on a node started without compiled queries it reports `None`.

# `defra.node_options.compiled_queries.cache`: Compiled queries are kept on disk, within a size limit

- **Parents:** ["defra.node_options.compiled_queries"]
- **Scenarios:** ["node::compiled_queries::a_node_on_disk_keeps_its_compiled_queries_across_a_restart", "node::compiled_queries::the_compiled_query_directory_stays_within_its_limit", "node::compiled_queries::a_node_in_memory_writes_no_compiled_query_file", "node::compiled_queries::a_compiled_query_limit_under_the_minimum_fails_startup", "node::compiled_queries::a_purge_removes_the_compiled_query_files"]

A node whose store is on disk keeps the compiled queries it writes in the directory `compiled-queries` inside the store's directory, in files ending in `.sgax`, and reads them back at its next start, before it answers its first query, so a query it compiled before the restart is not compiled again. Adding or changing a collection ends every compiled query written before the change, on disk and in memory: each is compiled again when it next earns it. A query is written only once it is compiled to machine code. The files in that directory never add up to more than the limit, 512 MiB unless the node is started with another: `NodeBuilder::with_compiled_query_cache_bytes(<bytes>)`, `api.compiled_query_cache_bytes` in the config file, or `defradb start --compiled-query-cache-bytes <bytes>`; when the limit is reached the node removes the files it used least recently. A limit under 16 MiB fails the startup of a node whose store is on disk with `compiled query cache size must be at least 16777216 bytes; turn compiled queries off instead`. A node whose store is in memory keeps its compiled queries in memory only and writes no file. The directory holds nothing the node cannot make again: removing it while the node is stopped loses no data, and the node compiles its queries again. A node whose store is encrypted at rest encrypts the query shapes it keeps and signs its files with keys derived from the at-rest key; files written under another key are ignored and replaced. Wiping a node removes the directory with its store. A node on the embedded storage profile keeps smaller limits unless it is given one: 16 MiB on disk and 4 MiB in memory.

# `defra.node_options.sleep_ticks`: A worker sleep never rounds a positive interval down

- **Parents:** ["defra.node_options"]
- **Scenarios:** ["worker::tests::fractional_sleeps_wait_for_the_first_whole_clock_tick"]
- **Scope:** "Native test in crates/foundation/workers/src/worker/tests.rs: Testo cannot advance a worker clock one microsecond at a time."

A worker sleep waits until the first whole microsecond covering the requested duration. Zero is immediately ready, 999 and 1000 nanoseconds take one tick, and 1500 nanoseconds take two. Deadlines beyond the clock range stop at its last tick instead of wrapping. Local and off-worker delays use that same rounding when submitted, before deducting time spent in the queue.

# `defra.node_options.compiled_queries.cache.reopen`: A node closed and opened again on its store finds its compiled queries free

- **Parents:** ["defra.node_options.compiled_queries.cache"]
- **Scenarios:** ["node::compiled_queries::a_node_reopened_on_its_store_at_once_finds_its_compiled_queries_free"]
- **Scope:** "in-process only: the compiled-query directory's lock and the worker pool belong to the process, and a node in a process of its own gives both up when it exits"

When a node on disk shuts down from outside its workers, its worker pool stops only once each of its blocking threads has run the jobs handed to it and stopped, so nothing such a job holds outlives the shutdown: a compiled-query round still running when the node shuts down has let go of the `compiled-queries` directory before the shutdown frees the directory (`defra.node.close.releases_compiled_query_cache`). Before that, the shutdown stops the compiled-query task and waits up to one second for the round it started; a round takes no further compile once its task was told to stop, so both waits are for at most the one compile under way. A shutdown called on a worker thread cannot wait for its own pool and leaves it to its owner (`Pool::stop` answers `OnWorker`), so this guarantee is for a shutdown the pool's owner runs. When the stop cannot start its waiting thread, it waits on its own caller under the same deadline instead of returning `Spawn`, so the guarantee holds there too. A node opened again at once on the same store, in the same process, after the previous one shut down and was dropped, therefore starts and answers its queries; it never fails with `compiled queries could not start: cache directory is locked by another process: <dir>/compiled-queries`. The pool waits for its blocking threads up to its shutdown deadline; a blocking job still running past it keeps running, and only then can it outlive the shutdown.

# `defra.node_options.compiled_queries.dates`: A compiled query returns dates, and never compares them

- **Parents:** ["defra.node_options.compiled_queries"]
- **Scenarios:** ["node::compiled_queries::a_query_that_returns_a_date_is_compiled_and_one_that_compares_it_is_not"]
- **Scope:** "in-process only: which queries a compiled form answered is read from the compiled-query report, a Rust surface with no HTTP, CLI or Go counterpart"

Returning a `DateTime` field does not keep a query from being compiled: a query that returns one, and does not filter, sort, group or aggregate on one, is answered by its compiled form whenever the same query without that field would be. The field comes back exactly as it does without compiled queries: the time that was written, with its own offset and with the trailing zeros of its fraction of a second left out (`.120Z` comes back as `.12Z`), or null. A query that filters, sorts, groups or aggregates on a `DateTime` field is answered without a compiled form, so a filter still matches by the moment a value names and not by its text: `2026-01-01T00:30:00+01:00` is before `2026-01-01T00:00:00Z`.

# `defra.node_options.compiled_queries.repeated`: A node answers a repeated query from its text

- **Parents:** ["defra.node_options.compiled_queries"]
- **Scenarios:** ["node::compiled_queries::a_repeated_query_gives_the_same_answer_and_is_counted", "node::compiled_queries::a_repeated_query_follows_a_schema_change"]

A node remembers each query it answered by the exact text of the request, and answers the same text again without parsing, checking or planning it. A remembered query is used only for a request with no variables, no operation name and no selected collection version, on a collection that is exactly as it was when the query was remembered and that has no policy, is not a view and is not chunked. A schema or index change therefore ends what was remembered for that collection: the next request runs the usual way and is remembered again. Node access control is checked on every request, so a caller refused on a fresh text is refused the same way on a remembered one. Remembering changes no answer and no error. Remembered queries use at most one sixteenth of the compiled queries memory limit, and when that is full the oldest are forgotten. `Node::compiled_query_stats` counts each such answer as `repeated`. A node with compiled queries off remembers nothing.

# `defra.node_options.compiled_queries.sharing`: A node tells its peers the query shapes it compiled

- **Parents:** ["defra.node_options.compiled_queries"]
- **Scenarios:** ["node::compiled_queries::a_peer_compiles_a_query_shape_another_node_ran", "node::compiled_queries::a_node_with_sharing_off_tells_its_peers_nothing"]

A node with P2P on tells its admitted peers each query shape it compiled to machine code after running it for its own clients, on the application topic `defradb/compiled-queries/1`. A peer that hears a shape it does not have prepares and compiles it in the background, so its first query of that shape finds it ready. A shape names collections, fields, operators, order and limits; it never carries a compared value, a document, or a query on a collection under an access policy. A node tells only the shapes it ran for its own clients, so a shape it only heard is never passed on, and a shape it heard never changes an answer: the node checks the shape against its own collections and refuses one that does not fit. Sharing is on unless the node is started with it off (`NodeBuilder::with_compiled_query_sharing(false)`, `api.compiled_query_sharing: false`, or `defradb start --no-compiled-query-sharing`), and a node with compiled queries off shares and accepts nothing. `Node::compiled_query_stats` reports the shapes a node shared, the shapes it received and prepared, the messages it refused, and the compiled shapes that did not reach its peers.

# `defra.node.close.releases_compiled_query_cache`: Closing a node releases its compiled-queries directory

- **Parents:** ["defra.node_options.compiled_queries.cache"]
- **Scenarios:** ["defra_node::compiled_query_release::a_reopened_node_always_finds_its_compiled_query_directory_free", "node::compiled_queries::a_closed_node_leaves_its_compiled_query_directory_free", "db::compiled_queries::a_close_succeeds_only_once_the_cache_directory_is_free", "node::compiled_queries::a_slow_compile_does_not_fail_a_shutdown"]

A node holds its compiled-queries directory for as long as it is open, and a shutdown that succeeds (`Node::shutdown`, and with it `defradb start`'s shutdown) returns only once that directory is released: the close runs after the worker pool has stopped, so a compile that outlasts the shutdown's one-second wait for its round but ends within the pool's shutdown deadline (`defra.node_options.compiled_queries.cache.reopen`) does not fail the shutdown. The close fails only if a round is using the directory's files at that moment, which takes a round still running past that deadline, or past the one-second wait when the shutdown is called on a worker thread, which cannot wait for its own pool. A node built over the same store directory in the same process afterwards therefore never fails with `compiled queries could not start: cache directory is locked by another process: <dir>/compiled-queries`, over any number of open, close and reopen cycles. A close that fails fails the shutdown with `compiled queries could not close: a background job still holds the cache`, and the directory stays locked until that job ends. A concurrent or later `Node::shutdown` caller sees that same failure, and `defradb start` exits with the error whether a purge or a signal stopped it.

# `defra.node_options.compiled_queries.uncommitted_schema`: A compiled query never outlives or predates its collection's committed definition

- **Parents:** ["defra.node_options.compiled_queries"]
- **Scenarios:** ["acp::dac::query_fast_path::a_transaction_that_adds_a_collection_registers_nothing_until_it_commits", "acp::dac::query_fast_path::a_read_only_transaction_answers_without_remembering_the_query"]
- **Scope:** "in-process only: the compiled-query report, and a transaction's uncommitted definition, are Rust surfaces with no HTTP, CLI or Go counterpart"

A node's compiled queries and remembered queries describe committed definitions only. Adding or patching a collection, or creating or dropping an index, inside an explicit transaction changes nothing the node has compiled or remembered until that transaction commits; a transaction that discards leaves no trace, and another caller is answered from the committed definition throughout. A read whose compiled plan names an index that has since been dropped is answered by the ordinary path, not refused with an error, and the request may still succeed.

A remembered query whose execution fails or times out reports that error once. It is never re-run from scratch, so a caller sees one error and one attempt, not two, and a timeout is not doubled. A collection's lens history that cannot be read fails the read rather than being served without its migrations.

Query compilation never changes an answer or an error: the rows, their order, their field values and every error are the same on a node with compiled queries on and on one with them off.

# `defra.node_options.vera_acp`: A C host decides document ACP on a Vera node

- **Parents:** ["defra.node_options"]
- **Scope:** "FFI only: `defradb start` and `NodeBuilder::with_vera` configure the same Vera document ACP, and testo has no FFI client"

A C host started with `document_acp_type` `"vera"` decides document ACP on the Vera node its `vera_` options name, as `defradb start --document-acp-type vera` does: every access read is verified against the deployment's consensus key, or against a home's committees when the `vera_home_` options give its trust root, policies and registrations are submitted by the node's Vera worker, and `defra_node_options` reports `DocumentACPType` as `remote`. Go's `"remote"` names the same thing.

# `defra.node_options.vera_acp.ffi_config`: The vera_ options configure the Vera node

- **Parents:** ["defra.node_options.vera_acp"]
- **Scenarios:** ["node::vera_tests::the_vera_options_configure_document_acp_on_a_vera_node", "node::vera_tests::remote_is_gos_name_for_vera", "node::vera_tests::the_rpc_address_scheme_is_kept_in_lowercase", "ws_url::tests::only_the_leading_scheme_is_replaced", "node::vera_tests::the_worker_keeps_its_journal_under_the_store_by_default", "node::vera_tests::the_node_identity_owns_the_policies_without_a_signer_key", "node::vera_tests::the_home_trust_options_configure_a_home_without_a_consensus_key", "node::vera_node_tests::a_c_host_decides_document_acp_on_a_vera_node"]

`vera_rpc_address` is the Vera node's JSON-RPC address, an `http` or `https` URL whose scheme may be in any case and is kept in lowercase, and whose websocket subscription is the same URL with its leading scheme replaced by `ws` or `wss`, its path and query as written, `vera_consensus_key` its deployment's consensus key in hex, `vera_deployment_id` the deployment in decimal, and `vera_genesis_id`, optional, its genesis identifier as 32 bytes in hex with or without `0x`. A host of a Vera home, whose finality no consensus key verifies, gives its trust root instead in six `vera_home_` fields, each hex with or without `0x` except the decimal `vera_home_epoch_length`: `vera_home_genesis` its genesis identifier as 32 bytes, `vera_home_epoch_length` the blocks in each epoch, `vera_home_historical_key` its historical BLS group key, `vera_home_activation_commitment` the epoch-0 committee's commitment as 32 bytes, `vera_home_committee` the borsh-encoded epoch-0 committee, and `vera_home_creator` the creator's Ed25519 public key as 32 bytes. With the six fields `vera_consensus_key` and `vera_genesis_id` are ignored and reads are verified under the home's committees from epoch 0. The node's policies are owned by `vera_signer_key`, a raw 32-byte secp256k1 private key, or when it is null by the `identity_ptr` identity's secp256k1 key. The Vera worker journals its submissions in `vera_worker_dir`, or `<db_path>/vera-worker` when that is empty, and keeps its signing key in the host keyring (`peer_keyring_get` and `peer_keyring_set`) when one is set, else in a file keyring at `<worker dir>/keys` unlocked by `DEFRA_KEYRING_SECRET`.

Identities other than the policies' owner act on the node's documents under their own authority: for an identity whose secp256k1, Ed25519 or P-256 key the library holds, the node signs that identity's Vera delegation itself, so it creates documents, reads what its relationships grant, and grants relationships on documents it owns, with no token from the host.

# `defra.node_options.vera_acp.ffi_refused`: Vera options that cannot work fail the start

- **Parents:** ["defra.node_options.vera_acp"]
- **Scenarios:** ["node::vera_tests::each_required_vera_option_is_named_when_missing", "node::vera_tests::malformed_vera_options_are_refused", "node::vera_tests::a_partial_home_trust_is_refused", "node::vera_tests::malformed_home_trust_options_are_refused", "node::vera_tests::the_policies_need_a_secp256k1_owner", "node::vera_tests::an_in_memory_node_names_its_worker_directory", "node::vera_tests::the_worker_key_needs_a_keyring", "node::vera_tests::a_host_keyring_needs_both_callbacks", "node::vera_keyring::tests::the_keyring_directory_is_created_only_when_the_node_uses_it", "node::vera_tests::a_start_refused_for_an_option_leaves_no_keyring_directory", "node::vera_tests::a_worker_dir_that_is_a_file_is_refused", "node::vera_tests::a_worker_dir_inside_a_file_is_refused", "node::vera_tests::a_store_worker_dir_inside_a_file_is_refused", "node::vera_tests::vera_options_without_vera_document_acp_are_refused"]

`defra_node_new` fails, and no node starts, with:
- `<field> is required for document_acp_type "vera"` when `vera_rpc_address`, `vera_deployment_id`, or `vera_consensus_key` without a home trust root, is null or empty;
- `vera_deployment_id '<value>' is not a deployment number in decimal`;
- `vera_rpc_address: <cause>` for text that is not a URL, `vera_rpc_address: the scheme is <scheme>, not http or https` for a URL the Vera client cannot reach, `vera_rpc_address: the address must start with <scheme>://` for an http or https URL written without `//`, and `vera_rpc_address: the address holds a space or a control character` for one with a space or control character inside it;
- `vera_consensus_key: <cause>` for text that is not a consensus public key in hex, with or without `0x`;
- `vera_genesis_id: <n> bytes, not 32`, or `vera_genesis_id: <hex error>` for text that is not hex;
- `<field> is required when any vera_home_ option is set` for each missing one of `vera_home_genesis`, `vera_home_epoch_length`, `vera_home_historical_key`, `vera_home_activation_commitment`, `vera_home_committee` and `vera_home_creator`;
- `vera_home_genesis: <n> bytes, not 32`, `vera_home_genesis: <hex error>`, and the same for `vera_home_activation_commitment` and `vera_home_creator`; `vera_home_historical_key: <cause>` for a historical key that is not a consensus public key in hex, `vera_home_committee: <hex error>` for a committee that is not hex; `vera_home_epoch_length '<value>' is not a positive number in decimal`;
- `vera_signer_key must be a 32-byte secp256k1 private key, got <n> bytes`, also when `vera_signer_key` is set and `vera_signer_key_len` is 0 or less: the `identity_ptr` identity owns the policies only when `vera_signer_key` is null;
- `vera_signer_key is not a secp256k1 private key: <cause>` for 32 bytes that are not one, such as all zeros;
- `document_acp_type "vera" needs vera_signer_key or a secp256k1 identity_ptr to own the node's Vera policies` with neither set, `document_acp_type "vera" requires a secp256k1 identity or vera_signer_key; the identity's key is <type>` for another key type, `document_acp_type "vera" needs the identity's secp256k1 private key, which the host keeps; pass it as vera_signer_key` for a secp256k1 identity whose key the host keeps (a remote signer), and `document_acp_type "vera" cannot sign with a bearer token identity; pass vera_signer_key` for an identity a bearer token stands for;
- `vera_worker_dir is required for a node whose store is in memory: the Vera worker's journal must survive restarts`;
- `vera_worker_dir: <path> is not a directory` when the worker directory, `vera_worker_dir` or the store's `vera-worker`, or the nearest of its parents that exists, is not a directory, `<path>` naming that file; a worker directory that does not exist yet is valid, and checking it creates nothing;
- `vera_worker_dir: <worker dir>: <cause>` when the worker directory or a parent cannot be read;
- `peer_keyring_get and peer_keyring_set must be set together` when only one of the two is set;
- `the Vera worker keeps its signing key in a keyring: set peer_keyring_get and peer_keyring_set, or DEFRA_KEYRING_SECRET to unlock a file keyring at <worker dir>/keys` with no keyring;
- `the vera_ options are set but document_acp_type is "local"; set it to "vera"` when a `vera_` option other than `vera_chain_id`, the `vera_home_` fields included, is set without choosing Vera.

A start refused for one of these options creates no file keyring: the `<worker dir>/keys` directory is created only when the node first uses the keyring, after every option is read. A start that fails later, at the Vera node, keeps the worker's journal and keyring, which a later start reuses.

A library built without the `vera` feature fails `"vera"` and `"remote"` with `this build does not include Vera ACP; rebuild with the vera feature`.

# `defra.node_options.vera_acp.ffi_go_chain`: Go's chain ACP options stay refused

- **Parents:** ["defra.node_options.vera_acp"]
- **Scenarios:** ["node::startup_tests::every_go_chain_acp_option_is_refused", "node::startup_tests::empty_go_chain_slots_are_unset"]

`remote_dac_log_id`, `remote_dac_grpc_address`, `remote_dac_comet_rpc_address` and `vera_chain_id` configure Go's chain ACP, which this implementation has no client for. Any of them set to a non-empty string fails `defra_node_new` with `not supported yet: Go's chain ACP options (remote_dac_ and vera_chain_id); for remote document ACP set document_acp_type "vera" and the vera_ options`. An empty string is unset.
