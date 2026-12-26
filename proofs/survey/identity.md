# Survey: `crates/building-blocks/identity/`

## Purpose

Identity management for DefraDB nodes: the `Identity`/`FullIdentity` traits,
`RawIdentity` (Ed25519 / secp256k1 / secp256r1 backed), the validated `Did`
newtype (did:key), `IdentityContext` propagation, and JWT bearer-token
generation + verification (`new_token`, `from_token`, and the `auth` module:
`verify_bearer`, `authenticate`, `request_context`). It is the layer that
turns a signed bearer token into an authenticated actor DID, for every
surface: HTTP, the P2P management channel, pinc's identity challenge and
pg-compat all call `identity::auth::authenticate` or `verify_bearer`.

## State machines

- **Token verification (implicit security state machine).** `from_token`
  resolves an ML-DSA-65 header `kid` against configured signing keys or
  reconstructs the pubkey from a legacy `sub`, derives a DID, and rejects
  unless (a) the JWT header alg matches the `key_type` claim, (b) a compact
  reference binds the resolved key type and key bytes and the token omits
  full-key claims, (c) the signature verifies, and (d) a legacy `iss` equals
  the DID derived from the pubkey. `auth::verify_bearer` checks, in order, key
  type, subject/reference, signature and issuer, then nbf/exp with a 60s
  clock-skew window, then the audience. States:
  unverified → {rejected | identity} → {expired/not-yet-valid/aud-mismatch | ok}.
- No explicit lifecycle enums; `RawIdentity`, `Did`, `IdentityContext` are
  immutable value types / glue.

## Candidates

| name | kind | property | already-modeled | priority |
|------|------|----------|-----------------|----------|
| JWT issuer/key-reference binding | Lean/TLA+ | A legacy token only validates as DID `d` if `iss == did(sub-pubkey) == d`; a compact ML-DSA-65 token only validates through a configured key whose type and bytes bind its `kid`, and header-alg == key_type throughout | yes — `AuthKeyReference.tla` and `AuthKeyReference.lean` | medium |
| Token temporal validity | TLA+ | With clock skew S, accept iff `nbf <= now+S` and `exp+S >= now`; under bounded clock divergence between issuer and verifier no expired token is accepted and no fresh token is spuriously rejected | yes — `RequestAuth.tla` (skew window, dispatch re-check of `exp`) and `RequestAuth.lean` (`accept_iff_all_pass`, `reason_is_first_failing`) | low |
| DID derivation determinism | Lean | `did()` is a pure deterministic function of the public key; equal pubkeys ⇒ equal DIDs (content-addressing of identity) | no | low |

## Verdict

**Mostly plumbing, one genuinely security-relevant gap.** `RawIdentity`, `Did`,
`IdentityContext`, key-type dispatch, and DER/JWT encoding are glue covered by
the crate's own go-compat + property tests. The one property worth a small
formal slice is **JWT issuer binding / algorithm-confusion resistance**: the
Auth TLA+ slice *assumes* token verification is sound but does not model it.
A focused Lean lemma (issuer == did(sub) ∧ alg == key_type ⇒ no cross-key/DID
impersonation) would discharge that assumption. Temporal/skew and DID
determinism are lower-value. Verdict: model_worthy = true, but narrowly.
