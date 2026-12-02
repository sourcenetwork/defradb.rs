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
