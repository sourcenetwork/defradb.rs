# Management-Channel Auth: TLA+ Model Design

Date: 2026-06-02. Scope: #1012 A2 security counterpart to the B3 replication
model. The model asks whether a remote actor can mutate node configuration
without a fresh, scope-correct actor-DID authorization.

The requested `brainstorming` skill was not available in this Codex session, so
this document records the equivalent design pass: properties, state machine,
adversary model, entry-point assumptions, and TLC runs.

## Grounded Facts

| Concern | Source | Model interpretation |
|---|---|---|
| HTTP auth middleware | `crates/surfaces/http/src/auth_middleware.rs` | Matched routes are classified by `route_permission` (`Exempt`, `IdentityOnly` or `Dynamic`); non-exempt routes parse an Authorization bearer token and insert the DID before handler dispatch. The middleware only authenticates: it checks no node permission. |
| Token identity | `crates/building-blocks/identity/src/auth/authenticate.rs`; `crates/building-blocks/identity/src/auth/verify.rs` | The middleware hands the bearer token to the shared `identity::auth::authenticate`, which every surface uses: it is parsed, signature-checked, expiry/not-before/audience-checked by `verify_bearer`, and reduced to an actor DID. Invalid or expired tokens do not become identities; a request with no token acts as no one. The decision itself is modeled in `RequestAuth.tla`. |
| NAC permission check | `crates/database/db/src/access/nac.rs` | `DB::check_node_access_as` (autocommit) and `DB::check_node_access_in_txn` (in the request's transaction) check the current NAC grant set for the exact `NodePermission`, after the ones Go checks before it, as the request's identity (the wildcard for no identity; the node's own identity holds every permission). Every surface reaches this one check through the operation it calls (`NodeAccessCore.tla`). |
| P2P collection mutations | `crates/surfaces/http/src/handlers/p2p/collections.rs`; `crates/surfaces/p2p-adapter/src/peer.rs`; `crates/surfaces/p2p-adapter/src/pinc.rs` | Add/delete P2P collections require `P2pCollectionAdd` / `P2pCollectionDelete`, checked by `PincP2PAdapter::check_nac` for the identity the shared `defra_p2p_adapter::peer` operation is bound to. |
| P2P replicator mutations | `crates/surfaces/http/src/handlers/p2p/replicators.rs`; `crates/surfaces/p2p-adapter/src/pinc.rs` | Add/delete replicators require `P2pReplicatorAdd` / `P2pReplicatorDelete`, checked by `PincP2PAdapter::check_nac`. The handler passes the authenticated authorizer DID, through `defra_p2p_adapter::peer::ReplicatorExtras`, into explicit replay capability checks where applicable; the node's `Client::add_replicator` passes its request identity the same way. |
| DAC policy mutation | `crates/surfaces/http/src/handlers/acp.rs`; `crates/database/db/src/access/dac/` | `POST /api/v0/acp/policy` requires `DacPolicyAdd`, checked by `add_dac_policy_as`; the handler also requires a non-empty authenticated creator DID. |
| NAC grant/revoke mutation | `crates/surfaces/http/src/handlers/nac.rs`; `crates/database/db/src/access/nac_ops/` | Relationship add/delete require `NacRelationAdd` / `NacRelationDelete`, checked by the NAC operations in the database. Dynamic enable/disable/re-enable require authenticated DID and delegate admin checks to NAC itself. |
| P2P sync ingress | `crates/database/pinc/src/serve.rs`; `crates/database/p2p/src/sync/coordinator/authorizer.rs`; `crates/database/p2p/src/sync/coordinator/access.rs` | pinc stream dispatch authenticates transport-level signed P2P messages for some protocols and authorizes sync by PeerID/replicator state. This is not an actor-DID management authorization gate. The green model treats these sync streams as non-mutating for node configuration; the red PeerID-only run flips a hypothetical management stream to mutating and demonstrates the failure. |
| FFI / embedded P2P and DAC paths | `crates/entry-points/ffi/src/p2p/*.rs`; `crates/entry-points/ffi/src/acp/dac.rs`; `crates/surfaces/p2p-adapter/src/pinc.rs` | FFI wrappers run the operation as the caller's identity and the database checks it, as for HTTP. The adapters do no JWT auth, but every peer operation, the `get-p2p-peer-info` reads (`listen_addresses`, `shareable_address`, `sync_status`, `peer_details`) included, checks its node permission through `PincP2PAdapter::check_nac` for the identity their binding (`ManagedP2PSystem::ops_for`) names; unbound ops name no identity and are refused while node ACP is on. That check is `DB::check_node_access_as`, modeled in `NacOrder`. This model scopes the green proof to remote HTTP management paths. |

The source-level primitive the model's `ActorGate` permission check stands for
is `DB::check_node_access_as` / `DB::check_node_access_in_txn`, after
`auth_middleware` has authenticated the token.

## Model

`Auth.tla` is a standalone control-state model. It does not depend on the DAG
replication model because the security question is about request authorization,
not block ancestry.

Each request carries:

- a state in `{unverified, verified, authorized, executed, rejected}`;
- an entry point;
- a presented actor DID;
- a required node permission;
- a credential state in `{absent, invalid, valid, expired, revoked, replayed}`.

The node carries a mutable NAC grant set `grants`, modeled as actor/permission
pairs. A separate environment action can grant, revoke, expire, or replay
credentials to represent another already-authorized management operation or time
passing between verification and authorization. `MutableGrantPairs` bounds
arbitrary grant/revoke exploration per scenario so TLC checks stay small; stale
credential revocation is still modeled directly.

Entry points carry two static attributes:

- `EntryCanMutate[e]`: whether this entry point can trigger a node-config
  mutation in this scenario.
- `GateByEntry[e]`: one of `ActorGate`, `DidOnlyGate`, `PeerGate`, or `NoGate`.

Only `ActorGate` is the remote management gate proved by this model: it requires
a fresh signature-verified actor-DID token and then checks the current NAC grant
for the specific permission. `DidOnlyGate` is useful for documenting FFI/local
paths; it is not equivalent to HTTP JWT verification.

## Invariants

- `INV_NoMutationWithoutVerifiedActor`: if a request reaches `executed`, it must
  have passed a fresh actor-DID verification. PeerID-only execution violates
  this.
- `INV_NoStaleReplay`: if a request reaches `authorized` or `executed`, the
  credential used at authorization time must have been `valid`, not expired,
  revoked, invalid, absent, or replayed.
- `INV_PermissionScoped`: if a request reaches `executed`, the actor must have
  held the exact required node permission at authorization time.
- `INV_AllEntryPointsGated`: every entry point marked as able to trigger a
  management mutation must use `ActorGate`.

The model snapshots the credential and permission verdict at authorization time.
That matters: a token or grant expiring after a correct authorization should not
retroactively make the earlier authorization unsafe.

## TLC Runs

Red runs:

- `MC_Auth_Red_PeerOnly`: a hypothetical pinc management stream is marked as a
  mutating entry point but is only PeerID-gated. TLC reaches `executed` from an
  absent actor token, violating `INV_NoMutationWithoutVerifiedActor`.
- `MC_Auth_Red_Stale`: an actor verifies while valid, then the credential
  expires or is revoked. A cached authorization model still authorizes the request,
  violating `INV_NoStaleReplay`.
- `MC_Auth_Red_WrongScope`: a token is valid, but the actor has a different
  node permission. A token-only authorization model executes the mutation,
  violating `INV_PermissionScoped`.

Green run:

- `MC_Auth_Green`: HTTP P2P collection, P2P replicator, DAC policy, and NAC
  relationship mutations are all `ActorGate` entry points in the static
  entry-point table. The dynamic requests include one valid authorized request,
  one absent-token request, and one wrong-scope request; credential expiry,
  replay, and revocation can occur before authorization. pinc sync streams and
  embedded-direct adapter calls are present as non-remote-management entries, so
  their PeerID/DID-only gates do not satisfy `INV_AllEntryPointsGated` unless
  they are kept out of the mutating remote-management surface. The strict gate
  rechecks token freshness and the current permission at authorization time; all
  invariants hold.

## Recommendation

For remote node configuration management, keep the current HTTP route-table plus
handler-level NAC gates: no node-config mutation should execute without a fresh,
scope-correct, non-revoked actor-DID.

The source review did not find a current pinc stream that mutates node
configuration. If one is added, `pinc/src/serve.rs` must not rely on PeerID or
transport signatures alone; it needs an actor-DID gate equivalent to the HTTP
path. Likewise, any embedded or FFI surface that is exposed to untrusted callers
must be wrapped by a gate equivalent to `ActorGate`, not only a raw adapter call.
