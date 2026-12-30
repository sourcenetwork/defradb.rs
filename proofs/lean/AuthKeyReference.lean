/-!
# AuthKeyReference: compact ML-DSA-65 bearer claims

A bearer token names its signer. The legacy format writes the full public key
in `sub` and its DID in `iss`, which makes an ML-DSA-65 Authorization header
larger than many proxies accept. The current ML-DSA-65 format instead writes a
short `kid` in the protected header, omits `sub` and `iss`, and keeps the
signature.

What must never happen:
* a compact ML-DSA-65 token embeds the public key or DID in `sub`/`iss`;
* another key type loses its legacy self-contained claims;
* a token reference resolves to a key of a different type or to a key whose
  computed reference is not the presented `kid`.

Rust anchors: `crates/building-blocks/identity/src/token/mod.rs`
`new_token_with_format`, `from_token_with_resolver`; `token/claims.rs`
`IdentityClaims`; `token/encoding.rs` `encode_raw_key_reference`;
`crates/building-blocks/identity/src/key_resolver.rs` `key_reference`,
`ConfiguredKeys::resolve`.
-/

namespace AuthKeyReference

-- The identity key types a bearer token can name.
inductive IdentityKeyType where
  | ed25519
  | secp256k1
  | secp256r1
  | bls12381
  | mlDsa65
  deriving DecidableEq, Repr

-- The fields a token carries after protected-header and claim encoding.
structure EncodedToken where
  -- The header's `ver`; `none` when the header carries no `ver` field.
  version : Option Nat
  kid : Option Nat
  sub : Option (List Nat)
  iss : Option String
  keyType : IdentityKeyType
  deriving DecidableEq, Repr

-- Format version 2 is the compact key-reference format.
def compactVersion : Option Nat := some 2

-- The full-key format writes no `ver` field at all, as `encode_raw` does.
def legacyVersion : Option Nat := none

-- An ML-DSA-65 token stores the key reference in `kid` and leaves the two
-- full-key identity claims empty.
def compactToken (reference : Nat) : EncodedToken :=
  { version := compactVersion,
    kid := some reference,
    sub := none,
    iss := none,
    keyType := .mlDsa65 }

-- Every other key type keeps the self-contained representation unchanged.
def fullKeyToken (keyType : IdentityKeyType) (publicKey : List Nat)
    (issuer : String) : EncodedToken :=
  { version := legacyVersion,
    kid := none,
    sub := some publicKey,
    iss := some issuer,
    keyType := keyType }

-- The token encoding selected by `new_token_with_format`: ML-DSA-65 is
-- compact; all other key types are unchanged.
def encodedToken (keyType : IdentityKeyType) (publicKey : List Nat)
    (reference : Nat) (issuer : String) : EncodedToken :=
  if keyType = .mlDsa65 then compactToken reference
  else fullKeyToken keyType publicKey issuer

-- The bytes spent on full-key identity claims: hex subject plus DID issuer.
def identityClaimBytes (token : EncodedToken) : Nat :=
  (match token.sub with
  | none => 0
  | some publicKey => publicKey.length * 2) +
  (match token.iss with
  | none => 0
  | some issuer => issuer.length)

-- Promise: an ML-DSA-65 token carries version 2 and its `kid`, and omits the
-- public key and issuer from the payload.
theorem ml_dsa_uses_compact_claims (publicKey : List Nat) (reference : Nat)
    (issuer : String) :
    let token := encodedToken .mlDsa65 publicKey reference issuer
    token.version = some 2 ∧ token.kid = some reference ∧ token.sub = none ∧
      token.iss = none := by
  -- Unfold the ML-DSA-65 branch and the compact claim shape.
  simp [encodedToken, compactToken, compactVersion]

-- Promise: compact ML-DSA-65 claims consume zero bytes for full-key identity
-- data, whatever the public-key and DID lengths are.
theorem compact_claim_bytes_do_not_depend_on_the_key (publicKey : List Nat)
    (reference : Nat) (issuer : String) :
    identityClaimBytes (encodedToken .mlDsa65 publicKey reference issuer) = 0 := by
  -- Both full-key claim fields are absent.
  simp [identityClaimBytes, encodedToken, compactToken]

-- Promise: every other key type keeps the legacy full-key representation.
theorem other_key_types_keep_full_key_claims (keyType : IdentityKeyType)
    (publicKey : List Nat) (reference : Nat) (issuer : String)
    (notMlDsa : keyType ≠ .mlDsa65) :
    let token := encodedToken keyType publicKey reference issuer
    token.version = none ∧ token.kid = none ∧ token.sub = some publicKey ∧
      token.iss = some issuer := by
  -- The non-ML-DSA branch is the unchanged full-key token.
  simp [encodedToken, fullKeyToken, legacyVersion, notMlDsa]

-- Promise: the identity-claim bytes for another key type are exactly the
-- hex public key plus the DID issuer.
theorem full_key_claim_bytes_keep_key_and_issuer (keyType : IdentityKeyType)
    (publicKey : List Nat) (reference : Nat) (issuer : String)
    (notMlDsa : keyType ≠ .mlDsa65) :
    identityClaimBytes (encodedToken keyType publicKey reference issuer) =
      publicKey.length * 2 + issuer.length := by
  -- The full-key branch keeps both fields.
  simp [identityClaimBytes, encodedToken, fullKeyToken, notMlDsa]

-- The configured key a resolver returns for a reference.
structure ResolvedKey where
  keyType : IdentityKeyType
  publicKey : List Nat
  deriving DecidableEq, Repr

-- A stable tag for each key type before hashing its public bytes.
def keyTypeTag : IdentityKeyType → Nat
  | .ed25519 => 1
  | .secp256k1 => 2
  | .secp256r1 => 3
  | .bls12381 => 4
  | .mlDsa65 => 5

-- The SHA-256 key reference computed from the key type and bytes, abstracted
-- by a deterministic fold. Collision resistance is the crypto boundary.
def computedReference (keyType : IdentityKeyType) (publicKey : List Nat) : Nat :=
  publicKey.foldl (fun acc byte => acc * 131 + byte) (keyTypeTag keyType)

-- The resolver returns a key only when the presented reference is configured.
def resolveKey (configured : List (Nat × ResolvedKey)) (reference : Nat) :
    Option ResolvedKey :=
  (configured.find? (fun pair => pair.1 == reference)).map Prod.snd

-- The guard `from_token_with_resolver` runs before signature verification:
-- the resolved key's type and recomputed reference must both match the token.
def acceptResolved (reference : Nat) (claimedType : IdentityKeyType)
    (key : ResolvedKey) : Bool :=
  (computedReference key.keyType key.publicKey == reference) &&
    (key.keyType == claimedType)

-- Promise: an accepted resolved key has the claimed type and hashes back to
-- the token's key reference.
theorem accepted_resolved_key_is_bound (reference : Nat)
    (claimedType : IdentityKeyType) (key : ResolvedKey)
    (accepted : acceptResolved reference claimedType key = true) :
    computedReference key.keyType key.publicKey = reference ∧
      key.keyType = claimedType := by
  -- The Boolean conjunction gives both equalities.
  simp [acceptResolved] at accepted
  exact accepted

-- Promise: a reference no configured entry carries resolves to no key.
theorem unknown_reference_refused (configured : List (Nat × ResolvedKey))
    (reference : Nat) (unconfigured : ∀ pair ∈ configured, pair.1 ≠ reference) :
    resolveKey configured reference = none := by
  -- `find?` finds nothing when no entry's reference matches.
  simp only [resolveKey, Option.map_eq_none', List.find?_eq_none]
  intro pair member
  simpa using unconfigured pair member

-- Promise: a configured key resolves to itself and is accepted when its type
-- matches the claim and its computed reference matches `kid`.
theorem configured_reference_resolves (reference : Nat)
    (claimedType : IdentityKeyType) (key : ResolvedKey)
    (sameType : key.keyType = claimedType)
    (sameReference : computedReference key.keyType key.publicKey = reference) :
    resolveKey [(reference, key)] reference = some key ∧
      acceptResolved reference claimedType key = true := by
  -- The one configured entry is found and every guard holds.
  have referenceMatches :
      (computedReference key.keyType key.publicKey == reference) = true := by
    simp [sameReference]
  have typeMatches : (key.keyType == claimedType) = true := by
    simp [sameType]
  simp [resolveKey, acceptResolved, referenceMatches, typeMatches]

end AuthKeyReference
