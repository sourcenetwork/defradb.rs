# Survey: `crates/surfaces/http/`

## Purpose
Axum-based HTTP API server exposing Go-compatible DefraDB endpoints (`/api/v1`,
`/api/v0`): GraphQL, REST collections/documents, transactions, P2P management,
ACP/NAC, index, backup, lens, views, blocks. Almost entirely request routing,
header parsing, JSON (de)serialization, and delegation to operation traits
(`AppState` holds boxed trait objects). Real logic lives in `query`, `db`,
`p2p`, `acp`, `nac`, `identity`, `crdt`. The http crate is the enforcement
boundary, not the source of the behaviors being enforced.

## State machines
- **Request auth gate** (`auth_middleware.rs` + `route_permissions.rs`):
  per-request transition `unverified -> verified -> executed | rejected`.
  Route is classified `Exempt | IdentityOnly | Dynamic`; non-exempt routes
  hand the `Authorization` header to the shared
  `identity::auth::authenticate` (`crates/building-blocks/identity/src/auth/authenticate.rs`),
  which verifies a Bearer JWT (signature, exp/nbf, audience = Host or an
  allowed origin's host) to a DID. The node permission is then checked by the
  database core inside the operation the handler calls, as on every other
  surface (`NodeAccessCore.tla`). The token decision itself is `RequestAuth.tla`.
- Token decision (`identity::auth::authenticate`, shared with P2P, pinc and
  pg-compat): `absent | invalid | valid | expired` reduced to an optional caller.
- No persistent/lifecycle status enums of its own; transactions, replicators,
  NAC enable/disable etc. are delegated downstream.

## Candidates
| name | kind | property | already-modeled | priority |
|------|------|----------|-----------------|----------|
| Management-auth gate | TLA+ | no remote config mutation without fresh, scope-correct actor-DID authorization; invalid/expired/revoked creds never authorize | yes (`Auth.tla` / `Auth_DESIGN.md`, anchored on `auth_middleware.rs` and the core's `DB::check_node_access_as`; the one core decision for every surface is `NodeAccessCore.tla`; the token decision is `RequestAuth.tla` on `identity::auth::authenticate`) | low |
| Route-permission completeness | none | every registered route maps to a permission; unknown -> safe default | covered by exhaustive unit test `all_registered_routes_return_expected_permission` + `Auth.tla` gating assumption | low |
| JSON wire / Go-compat shape | none | response format parity | integration tests (`tools/integration-test`) + FFI Go suite | low |

## Verdict
**Not model-worthy as a new slice.** The single security state machine worth
proving — the request authorization gate — is already formally modeled by the
existing `Auth.tla` slice, which cites this crate's files verbatim as its
grounded facts (green run + red runs for PeerID-only, stale-grant, wrong-scope).
Everything else is routing/serialization plumbing validated by integration and
FFI tests. No new TLA+ or Lean work is warranted here.
