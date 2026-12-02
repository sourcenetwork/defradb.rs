# `defra.node.p2p_application_topics`: An embedder publishes and subscribes to application P2P topics

- **Parents:** ["defra"]
- **Scenarios:** ["net::application_topics::application_topics_publish_subscribe_attribute_and_bound_payloads"]

An embedder running the pinc transport can call `Node::subscribe_p2p_topic` and `Node::publish_p2p_topic` with an application topic name such as `station/up`; the name must be non-empty and must not start, end, or repeat `/`, otherwise the call fails with `invalid request: application topic name must be non-empty and must not start, end, or repeat '/'`. The wire topic is always `/defra-app/<name>`, so it cannot collide with DefraDB's document, collection, KMS, or sync topics. An application payload is at most 65,536 bytes (`Node::max_p2p_topic_payload()`); a larger payload fails with `invalid request: application topic payload is <size> bytes, over the 65536 byte limit` and is not sent. A subscriber receives each message with the application topic name, the authenticated pinc publisher identity, and the original bytes; its bounded queue holds 64 messages, and further messages for a full subscriber are dropped. A message whose publisher identity has been revoked is dropped before it reaches any subscriber. These operations require pinc and fail with `application topics require the pinc transport` on a node with another transport or no P2P.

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
