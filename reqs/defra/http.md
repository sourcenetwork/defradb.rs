# `defra.http`: The HTTP API this node serves

- **Parents:** ["defra"]

What the HTTP surface answers beyond what Go's integration suite checks.

# `defra.http.openapi`: `GET /openapi.json` describes the routes this node serves

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::openapi_document::a_node_serves_the_document_of_its_routes_and_its_alias", "handlers::openapi::tests::serves_a_document_that_describes_this_server", "handlers::openapi::tests::the_short_lived_alias_serves_the_same_document", "handlers::openapi::tests::gos_operations_survive_the_replacement", "openapi::tests::every_route_in_the_table_is_documented", "openapi::tests::generated_operations_use_the_rust_error_envelope", "openapi::tests::checked_in_document_matches_the_generator", "openapi::tests::generated_document_is_byte_stable", "openapi::tests::rendered_keys_are_sorted_whatever_the_map_order", "openapi::tests::security_matches_what_the_edge_actually_requires", "openapi::tests::the_bearer_scheme_points_at_the_operations_that_need_a_caller"]
`GET /openapi.json` answers an OpenAPI 3.0.3 document with content type `application/json` that describes the routes this node serves rather than copying Go's: every route the node registers appears with its method, and every operation the pinned Go baseline describes appears unchanged, schema included. An operation the node generates carries the security the edge enforces, no security at all for an exempt route, and `[{}, {bearerToken: []}]` for a route that decides for itself and runs unauthenticated when DAC and NAC are off. It declares the JSON error envelope returned by `HttpError` as its default response: required `error`, optional stable `code`, and optional `aborted` or `indeterminate` write `outcome`. That default response does not describe axum extractor rejections or the empty timeout and admitted-task failure bodies. The documented `GET /graphql/ws` operation declares `501` and the default error response, with no success response. A route mounted at the root rather than under `/api/v0` states `servers: [{url: "/"}]` on its path, so it does not inherit the document's versioned mounts. The bearer scheme's description says that an operation's `security` overrides it, naming the two shapes: `[{bearerToken: []}]` for an operation that always rejects an unidentified caller, which needs a token even with DAC and NAC off, and `[{}, {bearerToken: []}]` for one that answers without a caller. `GET /openapi.rs.json` answers the same document. The served bytes are a generated artifact; `just build-openapi` updates it and `just check-openapi` fails when it is stale.

Only a Rust node answers this document; a Go node answers with Go's own, so the scenario runs under the in-process, rust-http and cli clients and not under go-http. It fetches both endpoints from the node the scenario already owns: over a socket under rust-http and cli, and from the handler the route serves under in-process, whose node serves no socket. The unit tests above cover the rest of the document inside `defra-http`, which is where it is built.

# `defra.http.graphql_get_read_only`: `GET /graphql` runs no mutation

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::graphql_get::a_mutation_sent_as_a_get_is_refused_and_writes_nothing", "node::graphql_get::a_mutation_selected_by_operation_name_in_a_get_is_refused_and_writes_nothing", "node::graphql_get::a_query_sent_as_a_get_answers", "handlers::graphql::query::tests::a_get_refuses_every_mutation_it_could_run"]

`GET /graphql`, under each API prefix (`/api/v0`, `/api/v1`, `/api`), runs reads only. A request whose `query` holds a mutation the node could run, the document's mutation when no `operationName` is given or the mutation `operationName` names, is refused before anything runs, whatever the caller's permissions: HTTP 400 with `{"error": "mutations are not allowed over GET /graphql: send them with POST", "outcome": "aborted"}`, and nothing is written. A query that `operationName` selects from a document that also holds a mutation runs as before and answers 200 with its data. Mutations go through `POST /graphql`, which checks write permission (`DocumentUpdate`, `DocumentDelete`) when node ACP is enabled; `GET` checks only `CollectionGet`. Subscriptions over GET are unchanged.

Go runs a mutation sent as a GET, so the refusals diverge under go-http (`.github/testo/divergences.txt`); the query scenario runs under every client.

# `defra.http.hybrid_key_exchange`: HTTPS prefers hybrid TLS key exchange

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::https_key_exchange::https_negotiates_hybrid_and_accepts_classical_clients"]

With the HTTPS server feature enabled, the native HTTP client offers `X25519MLKEM768` (X25519 + ML-KEM-768) first in TLS 1.3. The HTTPS server supports that group and negotiates it when the client prefers it. A TLS 1.3 client that offers only classical X25519 can still connect and make an HTTPS request. TLS 1.2 remains available for existing clients.
