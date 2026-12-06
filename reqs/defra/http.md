# `defra.http`: The HTTP API this node serves

- **Parents:** ["defra"]

What the HTTP surface answers beyond what Go's integration suite checks.

# `defra.http.openapi`: `GET /openapi.json` describes the routes this node serves

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::openapi_document::a_node_serves_the_document_of_its_routes_and_its_alias", "handlers::openapi::tests::serves_a_document_that_describes_this_server", "handlers::openapi::tests::the_short_lived_alias_serves_the_same_document", "handlers::openapi::tests::gos_operations_survive_the_replacement", "openapi::tests::every_route_in_the_table_is_documented", "openapi::tests::checked_in_document_matches_the_generator", "openapi::tests::generated_document_is_byte_stable", "openapi::tests::rendered_keys_are_sorted_whatever_the_map_order", "openapi::tests::security_matches_what_the_edge_actually_requires", "openapi::tests::the_bearer_scheme_points_at_the_operations_that_need_a_caller"]
`GET /openapi.json` answers an OpenAPI 3.0.3 document with content type `application/json` that describes the routes this node serves rather than copying Go's: every route the node registers appears with its method, and every operation the pinned Go baseline describes appears unchanged, schema included. An operation the node generates carries the security the edge enforces, no security at all for an exempt route, and `[{}, {bearerToken: []}]` for a route that decides for itself and runs unauthenticated when DAC and NAC are off. A route mounted at the root rather than under `/api/v0` states `servers: [{url: "/"}]` on its path, so it does not inherit the document's versioned mounts. The bearer scheme's description says that an operation's `security` overrides it, naming the two shapes: `[{bearerToken: []}]` for an operation that always rejects an unidentified caller, which needs a token even with DAC and NAC off, and `[{}, {bearerToken: []}]` for one that answers without a caller. `GET /openapi.rs.json` answers the same document. The served bytes are a generated artifact; `just build-openapi` updates it and `just check-openapi` fails when it is stale.

Only a Rust node answers this document; a Go node answers with Go's own, so the scenario runs under the in-process, rust-http and cli clients and not under go-http. It fetches both endpoints from the node the scenario already owns: over a socket under rust-http and cli, and from the handler the route serves under in-process, whose node serves no socket. The unit tests above cover the rest of the document inside `defra-http`, which is where it is built.

# `defra.http.hybrid_key_exchange`: HTTPS prefers hybrid TLS key exchange

- **Parents:** ["defra.http"]
- **Scenarios:** ["node::https_key_exchange::https_negotiates_hybrid_and_accepts_classical_clients"]

With the HTTPS server feature enabled, the native HTTP client offers `X25519MLKEM768` (X25519 + ML-KEM-768) first in TLS 1.3. The HTTPS server supports that group and negotiates it when the client prefers it. A TLS 1.3 client that offers only classical X25519 can still connect and make an HTTPS request. TLS 1.2 remains available for existing clients.
