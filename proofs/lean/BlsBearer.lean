/-!
A BLS12-381 key is an HTTP bearer and nothing else. The HTTP extractor
checks the token with `verify_bearer`, then acts as the token's did:key.
Postgres password login, a pinc peer-identity challenge, and a P2P
management actor token check it with `verify_bearer_signing_key_only`,
which runs the same check behind a verify-only key gate: the gate refuses
`Bls12381`; Ed25519, secp256k1, secp256r1, ML-DSA-65, and Ed25519 + ML-DSA-65
pass it. A verifier can still reject a signing key outside this gate: the
signature check before it, or the not-before, expiry, and audience checks
after it. This file does not claim those checks.

What must never happen: HTTP refuses a key type at this gate, one of the
other three verifiers accepts a BLS key, or the gate refuses a signing key.

Rust owners:
  crates/building-blocks/identity/src/auth/verify.rs  verify_bearer, verify_bearer_signing_key_only (VerifyOnlyKeys)
  crates/surfaces/http/src/identity_extractor.rs     authenticate_headers
  crates/database/pg-compat/src/handler/auth.rs      DIDAuthHandler::on_startup
  crates/database/pinc/src/transport.rs              PincTransport::get_peer_identity
  crates/surfaces/p2p-adapter/src/manage/auth.rs     verify_actor_token
-/

namespace BlsBearer

-- The six identity key types. Only the last one is verify-only.
inductive KeyType where
  -- A signing key `new_token` can mint.
  | ed25519
  -- A signing key `new_token` can mint.
  | secp256k1
  -- A signing key `new_token` can mint.
  | secp256r1
  -- An ML-DSA-65 signing key `new_token` can mint.
  | mldsa65
  -- A hybrid Ed25519 + ML-DSA-65 signing key `new_token` can mint.
  | ed25519MlDsa65
  -- A verify-only HTTP bearer. There is no signer for it in this process.
  | bls12381
deriving DecidableEq

-- The four places a token can authenticate a caller.
inductive Verifier where
  -- The HTTP bearer extractor. It calls `verify_bearer`, which has no gate.
  | http
  -- Postgres cleartext password login.
  | postgres
  -- A pinc peer-identity challenge.
  | pinc
  -- A P2P management actor token.
  | management
deriving DecidableEq

-- What the verifier tells the caller.
inductive Decision where
  -- The key type is allowed at this verifier.
  | accept
  -- The key type is verify-only, so this verifier refuses it.
  | refuse
deriving DecidableEq

-- The gate in `verify_bearer_signing_key_only`: BLS is refused, and every signing key is allowed.
def refuseVerifyOnly : KeyType → Decision
  -- The one verify-only type.
  | .bls12381 => .refuse
  -- Each type `new_token` can sign.
  | .ed25519 => .accept
  | .secp256k1 => .accept
  | .secp256r1 => .accept
  | .mldsa65 => .accept
  | .ed25519MlDsa65 => .accept

-- One verifier's answer for one key type. HTTP accepts every key type.
-- The other three call `verify_bearer_signing_key_only`, which applies the gate.
def decide (verifier : Verifier) (key : KeyType) : Decision :=
  -- Which verifier was asked.
  match verifier with
  -- HTTP never applies the verify-only refusal.
  | .http => .accept
  -- Postgres, pinc, and management all apply it.
  | .postgres | .pinc | .management => refuseVerifyOnly key

-- HTTP accepts every key type, including a BLS12-381 bearer.
theorem http_accepts (key : KeyType) : decide .http key = .accept := by
  -- The HTTP branch returns accept and does not read the key.
  rfl

-- Postgres, a pinc challenge, and a management actor token each refuse a BLS key.
theorem other_verifiers_refuse_bls (verifier : Verifier) (notHttp : verifier ≠ .http) :
    decide verifier .bls12381 = .refuse := by
  -- The HTTP case is the one `notHttp` rules out. Each other verifier asks
  -- `refuseVerifyOnly`, and a BLS key is refused.
  cases verifier
  · exact absurd rfl notHttp
  · rfl
  · rfl
  · rfl

-- The gate in `verify_bearer_signing_key_only` accepts every signing key. BLS is the key this excludes.
theorem signing_keys_accepted (key : KeyType) (signing : key ≠ .bls12381) :
    refuseVerifyOnly key = .accept := by
  -- Each signing key is its own accept arm. The BLS case is the one `signing` rules out.
  cases key
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · exact absurd rfl signing

end BlsBearer
