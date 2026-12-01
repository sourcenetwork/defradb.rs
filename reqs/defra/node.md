# `defra.node.query_timeout`: The query timeout bounds every GraphQL request

- **Parents:** ["defra"]

A node stops a GraphQL request, a query or a mutation, that runs longer than its query timeout. The time a mutation spends preparing its inputs, such as waiting on an embedding provider, counts toward it. The limit is 30 seconds unless the node sets another: `api.query_timeout` in a CLI node's config (`--query-timeout` on `defradb start`), `NodeBuilder::with_query_timeout` on an embedded Rust node, or `query_timeout_secs` in the C API's `DefraNodeInitOptions`. A zero value turns it off on the CLI and the builder; in the C options zero keeps the default and a negative value turns it off, because an all-zero struct is the default node. A browser (WASM) node keeps no limit.

# `defra.node.query_timeout.names_the_setting`: A request past the limit names the setting that lifts it

- **Parents:** ["defra.node.query_timeout"]
- **Scenarios:** ["node::query_timeout::a_write_past_the_query_timeout_names_the_setting_to_raise"]

A request that runs past the limit fails, writes nothing, and its error says what to change: `query execution timed out after <n> seconds; raise or turn off the node's query timeout: api.query_timeout in its config, with_query_timeout on its NodeBuilder, or query_timeout_secs in its C options`, with `1 second` when the limit is one second. The text names every surface's setting because the node cannot tell which one its caller uses.

# `defra.node.query_timeout.ffi`: A C host sets the query timeout in its node options

- **Parents:** ["defra.node.query_timeout"]
- **Scenarios:** ["node::tests::query_timeout_secs_sets_the_query_timeout"]

`query_timeout_secs` in `DefraNodeInitOptions` sets the limit in seconds: `0` keeps the default of 30 seconds, a positive value is the limit, and a negative value turns it off.
