# `defra.http`: The HTTP API this node serves

- **Parents:** ["defra"]

What the HTTP surface answers beyond what Go's integration suite checks.

# `defra.http.openapi`: `GET /openapi.json` describes the routes this node serves

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::openapi_document::a_node_serves_the_document_of_its_routes_and_its_alias", "handlers::openapi::tests::serves_a_document_that_describes_this_server", "handlers::openapi::tests::the_short_lived_alias_serves_the_same_document", "handlers::openapi::tests::gos_operations_survive_the_replacement", "openapi::tests::every_route_in_the_table_is_documented", "openapi::tests::the_collection_schema_has_view_storage_in_place_of_is_materialized", "openapi::tests::generated_operations_use_the_rust_error_envelope", "openapi::tests::checked_in_document_matches_the_generator", "openapi::tests::generated_document_is_byte_stable", "openapi::tests::rendered_keys_are_sorted_whatever_the_map_order", "openapi::tests::security_matches_what_the_edge_actually_requires", "openapi::tests::the_bearer_scheme_points_at_the_operations_that_need_a_caller"]
`GET /openapi.json` answers an OpenAPI 3.0.3 document with content type `application/json` that describes the routes this node serves rather than copying Go's: every route the node registers appears with its method, and every operation the pinned Go baseline describes appears unchanged, schema included, except that the `collection` schema has `ViewStorage`, with its three values, in place of Go's `IsMaterialized` (`defra.view.settings.storage.wire`), and `ViewHeadMerge` and `ViewSourceRetention`, each with its values and a description that says it has no effect yet (`defra.view.settings.head_merge`, `defra.view.settings.source_retention`). An operation the node generates carries the security the edge enforces, no security at all for an exempt route, and `[{}, {bearerToken: []}]` for a route that decides for itself and runs unauthenticated when DAC and NAC are off. It declares the JSON error envelope returned by `HttpError` as its default response: required `error`, optional stable `code`, and optional `aborted` or `indeterminate` write `outcome`. That default response does not describe axum extractor rejections or the empty timeout and admitted-task failure bodies. A route mounted at the root rather than under `/api/v0` states `servers: [{url: "/"}]` on its path, so it does not inherit the document's versioned mounts. `/graphql/ws` is not a route of this node: the document lists no such path, and a request to it under any API mount answers 404. The bearer scheme's description says that an operation's `security` overrides it, naming the two shapes: `[{bearerToken: []}]` for an operation that always rejects an unidentified caller, which needs a token even with DAC and NAC off, and `[{}, {bearerToken: []}]` for one that answers without a caller. `GET /openapi.rs.json` answers the same document. The served bytes are a generated artifact; `just build-openapi` updates it and `just check-openapi` fails when it is stale.

Only a Rust node answers this document; a Go node answers with Go's own, so the scenario runs under the in-process, rust-http and cli clients and not under go-http. It fetches both endpoints from the node the scenario already owns: over a socket under rust-http and cli, and from the handler the route serves under in-process, whose node serves no socket. The unit tests above cover the rest of the document inside `defra-http`, which is where it is built.

# `defra.http.document_leaves`: Reading a document by ID returns its scalar arrays

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::document_get::a_document_get_returns_the_same_leaves_as_graphql"]

`GET /api/v0/collections/{name}/document/{docID}` returns 200 with the readable document's `_docID`, scalars and scalar arrays, as if selected explicitly in GraphQL. Empty arrays stay empty, and element order and null positions are preserved. Related documents are not expanded. A missing document returns 404 with `{"error":"document not found or not authorized: <docID>"}`. These answers are the same in autocommit and in an explicit transaction reading the same data.

# `defra.http.graphql_get_read_only`: `GET /graphql` runs no mutation

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::graphql_get::a_mutation_sent_as_a_get_is_refused_and_writes_nothing", "node::graphql_get::a_mutation_selected_by_operation_name_in_a_get_is_refused_and_writes_nothing", "node::graphql_get::a_query_sent_as_a_get_answers", "handlers::graphql::query::tests::a_get_refuses_every_mutation_it_could_run"]

`GET /graphql`, under each API prefix (`/api/v0`, `/api/v1`, `/api`), runs reads only. A request whose `query` holds a mutation the node could run, the document's mutation when no `operationName` is given or the mutation `operationName` names, is refused before anything runs, whatever the caller's permissions: HTTP 400 with `{"error": "mutations are not allowed over GET /graphql: send them with POST", "outcome": "aborted"}`, and nothing is written. A query that `operationName` selects from a document that also holds a mutation runs as before and answers 200 with its data. Mutations go through `POST /graphql`, which checks write permission (`DocumentUpdate`, `DocumentDelete`) when node ACP is enabled; `GET` checks only `CollectionGet`. Subscriptions over GET are unchanged.

Go runs a mutation sent as a GET, so the refusals diverge under go-http (`.github/testo/divergences.txt`); the query scenario runs under every client.

# `defra.http.hybrid_key_exchange`: HTTPS prefers hybrid TLS key exchange

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::https_key_exchange::https_negotiates_hybrid_and_accepts_classical_clients"]

With the HTTPS server feature enabled, the native HTTP client offers `X25519MLKEM768` (X25519 + ML-KEM-768) first in TLS 1.3. The HTTPS server supports that group and negotiates it when the client prefers it. A TLS 1.3 client that offers only classical X25519 can still connect and make an HTTPS request. TLS 1.2 remains available for existing clients.

# `defra.http.sse_accept`: A subscription streams only when the client accepts event streams

- **Parents:** ["defra.http"]
- **Scenarios:** ["graphql_sse_recovery::subscriptions_accept_positive_sse_across_field_lines", "graphql_sse_recovery::subscriptions_refuse_zero_quality_and_lookalikes", "graphql_sse_recovery::a_read_does_not_switch_to_sse"]
- **Scope:** "Native tests in crates/surfaces/http/tests/integration/graphql_sse_recovery.rs: Testo cannot set repeated Accept fields or observe the negotiated subscription transport."

For a valid subscription on `POST /graphql`, an explicit `text/event-stream` range with positive quality selects the event stream. Splitting or combining the Accept list does not change that choice. A zero quality, a different subtype, a quoted reference or no offer does not opt in: a subscription that requires streaming returns 406. Ordinary reads still return JSON.

# `defra.http.outbound_hybrid_key_exchange`: Every outbound TLS client prefers hybrid key exchange

- **Parents:** ["defra.http.hybrid_key_exchange"]
- **Scenarios:** ["node::https_key_exchange::https_negotiates_hybrid_and_accepts_classical_clients", "node::https_key_exchange::pinc_wss_client_config_prefers_hybrid_key_exchange", "node::https_key_exchange::grpc_channel_prefers_hybrid_key_exchange", "node::https_key_exchange::direct_dialer_offers_hybrid_key_exchange_first"]

Every TLS connection the node opens offers `X25519MLKEM768` first in TLS 1.3: the shared `net` HTTP client (used by the CLI client, Vera JSON-RPC, OpenTelemetry export and native embedding requests), the direct socket dialer and PINC `wss://` carrier configuration, and the gRPC channel used by Orbis. The Vera light client's HTTP requests use reqwest with Rustls and AWS-LC; neither enables `prefer-post-quantum` itself, but `net` enables it on the one Rustls build the node links, so through Cargo feature unification they offer the hybrid group as well. Local TLS servers record the negotiated group for the HTTP client, the PINC `wss://` configuration, the shared provider and gRPC; the reqwest path negotiates the same group through its default Rustls provider. One upstream exception remains: the Vera light client's header WebSocket uses `tokio-tungstenite` without a TLS feature or connector, so a `wss://` header stream cannot make a TLS handshake and offers no group until `sourcenetwork/vera.rs#450` adds TLS or an injected stream.

# `defra.http.max_concurrent_requests`: The server serves no more than its set number of requests at once

- **Parents:** ["defra.http"]
- **Scenarios:** ["http::concurrency_limit::the_next_request_waits_until_a_permit_frees", "server::tests::concurrency_limit_holds_second_request_until_first_releases", "server::tests::cancelled_waiter_does_not_leak_concurrency_permit"]

The HTTP server admits at most `--max-concurrent-requests` requests at once (1000 by default; `0` means unlimited). With every place taken, the next request waits, unanswered, and is admitted only once an admitted request frees its place. The wait is inside the request timeout, so a queued request still waiting when `--request-timeout` passes (300 s by default) is answered 408 instead of waiting for a permit; with `--request-timeout 0` the wait has no bound. Removing the gate is client-visible: the extra request is answered at once instead of waiting.

A place is freed when the request is answered, not when its handler ends. Every handler runs as a task of the server's edge, so a request answered 408 by `--request-timeout`, or one whose client goes away, frees its place while its handler, and the pool work it started, run on to their end. Until that handler ends, the number of handlers running can exceed the limit: with a limit of 1, a request admitted after a timed-out one can run alongside its handler. The limit bounds requests waiting on an answer; the request timeout bounds how long one waits, not how long its work runs. This is how the limit behaved before it moved off tower's `ConcurrencyLimitLayer`, which sat at the same place.

testo cannot reach this: it has no action that holds a request inside the server's handler while another one is sent, which the check needs. The Rust test above drives the router `Server::router` builds for the node and holds its GraphQL handlers open, so nothing is covered only by a unit test.

# `defra.http.http2`: TLS clients negotiate HTTP/2 when the build serves it

- **Parents:** ["defra.http"]
- **Scenarios:** ["tls::certificate_flags_serve_https_and_reject_plaintext"]

A build with the `http2` feature offers `h2` and `http/1.1` in ALPN and answers HTTP/2 where a client picks it, so an HTTPS request comes back as `HTTP/2`; a client that asks for HTTP/1.1 alone stays on it. Without the feature, ours (`defra-node`, and `defra-pinc`'s TLS-only link) offers only `http/1.1`: a client that picks HTTP/2 elsewhere gets HTTP/1.1 from such a node, which is the point of the split, not a behaviour a client relies on. The default build keeps the feature, so a node and `defradb client` behave as before, `cargo test -p net --test client` (which needs `http2`) covers the negotiation and `net`'s `http1_only` test the pinning, but `net` carries no `mantra-macros` dev-dependency so neither is tagged; the `http2`-off shape is a build-graph property, asserted by `.github/scripts/assert-defra-node-graph.sh`.
