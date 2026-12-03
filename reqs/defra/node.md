# `defra.node.p2p_application_topics`: An embedder publishes and subscribes to application P2P topics

- **Parents:** ["defra"]
- **Scenarios:** ["net::application_topics::a_listed_publisher_reaches_the_subscriber_with_its_identity", "net::application_topics::a_peer_off_the_allow_list_is_refused_and_counted", "net::application_topics::a_full_subscription_keeps_64_messages_and_counts_the_rest", "net::application_topics::names_and_payloads_over_the_limits_are_refused_and_not_sent", "net::application_topics::a_revoked_publishers_later_messages_are_not_delivered", "net::application_topics::a_node_without_pinc_refuses_application_topics", "net::application_topics::a_held_subscription_ends_when_its_node_shuts_down"]
- **Scope:** "in-process client only: application topics are a Rust embedder API on `Node`, with no HTTP, CLI, FFI or Go surface"

An embedder running the pinc transport can call `Node::subscribe_p2p_topic` and `Node::publish_p2p_topic` with an application topic name such as `station/up`. These are methods of the embedded `Node` only; no HTTP route, CLI command or C API reaches them. The name must be non-empty and must not start, end, or repeat `/`, otherwise the call fails with `invalid request: application topic name must be non-empty and must not start, end, or repeat '/'`, and it is at most 244 bytes, so that its wire topic fits pinc's 255 bytes, otherwise the call fails with `invalid request: application topic name is <size> bytes, over the 244 byte limit`. The wire topic is always `/defra-app/<name>`.

Every subscription names who may publish to it: a list of pinc peer ids, or any peer the node admits (`P2pTopicPublishers::AnyAdmittedPeer`), which is never the default, so an open topic is a choice the embedder makes. An empty list admits no peer, so only the node's own publishes, which it does not receive, are on it. A peer id that is not one fails the subscription with `invalid request: application topic publisher <id> is not a pinc peer id: <reason>`. The receiving node checks each message's publisher, the pinc identity whose signature pinc verified, against the subscription's list before the message reaches the subscription; a message from a peer the list does not name is dropped and counted (`P2pTopicSubscription::refused_publishers`). A topic is therefore an access boundary only as far as its subscriptions' lists make it one.

An application payload is at most one pinc topic message, 65,536 bytes (`Node::max_p2p_topic_payload()`); a larger payload fails with `invalid request: application topic payload is <size> bytes, over the 65536 byte limit` and is not sent. A subscriber receives each message with the application topic name, the publisher's pinc peer id, and the original bytes. A subscription holds 64 undelivered messages; a message for a full subscription is dropped and counted (`P2pTopicSubscription::dropped_full`). Dropping a subscription removes it from the node, which then stays joined to the pinc topic. When the node shuts down, every subscription an embedder still holds returns the messages it already holds and then ends (`recv` returns `None`), and a new subscription is refused. The end is final: once `recv` has returned `None`, it and `try_recv` return nothing more, and a message a delivery under way at the shutdown queues after that is dropped, uncounted. pinc drops a message whose publisher this node revoked (`deny_p2p_peer`) before the node sees it; a message pinc handed over before the revocation is still delivered. Application messages share the node's admission lane for P2P events with replication. These operations require pinc and fail with `application topics require the pinc transport` on a node with no P2P.

# `defra.write_validator`: An embedder's validator of local writes

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::upsert::write_validator::a_write_validator_refuses_an_upsert_that_would_add", "mutation::upsert::write_validator::a_write_validator_refuses_an_upsert_that_would_update", "mutation::upsert::write_validator::a_write_validator_keeps_the_nodes_read_validator"]

An embedder may give a node a `query::access_hooks::WriteValidator` (`AccessHooks::with_write_validator`), asked `validate_write` for every local `add`, `update`, `upsert` and `delete` mutation a client sends, before ACP checks and before any block is built. `Err(message)` refuses the mutation with that message; `Ok(())` lets it run. An `upsert` is asked with both its `add` and its `update` input, whether its filter matches a document (the update arm) or not (the add arm), so a refusal blocks either arm and nothing is written. `truncate` collects no document inputs; it is asked with its effective filter instead (`defra.write_validator.truncate`). This embedding hook is Rust-specific; it changes no Go wire format.

# `defra.write_validator.once`: The validator is asked once per mutation

- **Parents:** ["defra.write_validator"]
- **Scenarios:** ["write_validation_once::a_write_validator_is_asked_once_per_mutation"]

An autocommit `add`, `update` (by DocID or by filter) or `delete` asks the write validator once, while the request is prepared, and runs with that approval: its first attempt finds the answer and does not end asking for it again. This holds per mutation: a request of several, such as two `add_Note`, or an `update_Note` and an `add_Note` the validator refuses, asks once for each. A refusal is asked once too and fails the mutation with the validator's message, such as `a note needs a body`. The validator is asked again only when the attempt's question differs from the one preparation asked: an update of a document created earlier in the same request (preparation does not know that document's ID yet, so the attempt asks with it), other target documents, or another collection version.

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
