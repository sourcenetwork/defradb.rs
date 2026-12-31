/-!
# PincHybridIdentity: exact-length hybrid and legacy origin acceptance

A pinc node proves an origin with a node id, a public key, and a signature.
This model covers Ed25519 and hybrid only. Rust also accepts P-256 (`02.`)
and ML-DSA-65 (`03.`), outside this domain. Here the node id is either the bare 32-byte Ed25519 key or a tagged hybrid id: the
algorithm tag `04.` followed by 64 lowercase hex characters of a 32-byte digest.
`NodeId::matches` binds the public key to the claimed id before `verify` checks
the signature, so a key for another node fails as a node-id mismatch even when
the signature also has the wrong length.

The hybrid public key is 1,984 bytes (32 Ed25519 then 1,952 ML-DSA-65) and its
signature is 3,373 bytes (64 then 3,309). Both signature halves must verify.
A legacy Ed25519 origin may omit its public key and use the node-id bytes; a
hybrid origin that omits its public key is refused. Local-link proofs have the
exact legacy 64-byte size or the hybrid 5,357-byte size (1,984-byte key then
3,373-byte signature), so a shortened hybrid proof cannot become a legacy one.

Rust anchors: `crates/database/pinc/src/identity.rs` `PincIdentity::from_seeds`,
`hybrid_seed`, `peer_id_from_seeds`; `crates/database/pinc/src/serve.rs`
`verify_signed_sender`; `crates/database/pinc/src/topics.rs`
`authenticate_origin`, `verify_origin`; `crates/database/pinc/src/local_link/proof.rs`
`Handshake::check`. Cryptographic primitive soundness and BLAKE3 collision
resistance are boundaries.
-/

namespace PincHybridIdentity

/-- The two origin forms accepted by a current node. -/
inductive IdentityAlg where
  | ed25519
  | hybrid
  deriving DecidableEq, Repr

def IdentityAlg.tag : IdentityAlg → Nat
  | .ed25519 => 1
  | .hybrid => 4

def IdentityAlg.publicKeyLen : IdentityAlg → Nat
  | .ed25519 => 32
  | .hybrid => 32 + 1952

def IdentityAlg.signatureLen : IdentityAlg → Nat
  | .ed25519 => 64
  | .hybrid => 64 + 3309

/-- A node id: its algorithm and 32-byte digest. For Ed25519 the "digest" is
the public key itself, as in `pinc_crypto::identity::NodeId`. -/
structure NodeId where
  alg : IdentityAlg
  bytes : List Nat
  deriving DecidableEq, Repr

/-- A 32-byte digest abstraction for a hybrid public key. Collision resistance
is a crypto boundary; this deterministic fold is enough to model binding. -/
def digest32 (publicKey : List Nat) : List Nat :=
  List.replicate 32 (publicKey.foldl (fun acc byte => (acc * 131 + byte) % 256) 7)

/-- `NodeId::from_public`: Ed25519 uses the public key bytes; every other
algorithm hashes the tag and key. -/
def deriveNode (alg : IdentityAlg) (publicKey : List Nat) : NodeId :=
  match alg with
  | .ed25519 => { alg := .ed25519, bytes := publicKey }
  | .hybrid => { alg := .hybrid, bytes := digest32 publicKey }

/-- `NodeId::matches`: exact key length, same algorithm and same bytes. -/
def NodeId.matches (id : NodeId) (alg : IdentityAlg) (publicKey : List Nat) : Bool :=
  publicKey.length == alg.publicKeyLen &&
    (let derived := deriveNode alg publicKey
     derived.alg == id.alg && derived.bytes == id.bytes)

/-- How pinc prints a node id. A hybrid id is `04.` plus 64 hex characters;
the hex characters encode a 32-byte digest, two characters per byte. -/
structure EncodedNodeId where
  tagPrefix : String
  hexChars : Nat
  lowercaseHex : Bool
  deriving DecidableEq, Repr

def encodeNodeId (id : NodeId) : EncodedNodeId :=
  { tagPrefix := if id.alg = .ed25519 then "" else "04.",
    hexChars := id.bytes.length * 2,
    lowercaseHex := true }

/-- Promise: a 32-byte hybrid node id encodes as `04.` plus 64 hex chars. -/
theorem hybrid_node_id_encoding (id : NodeId) (isHybrid : id.alg = .hybrid)
    (digestLen : id.bytes.length = 32) :
    (encodeNodeId id).tagPrefix = "04." ∧ (encodeNodeId id).hexChars = 64 := by
  simp [encodeNodeId, isHybrid, digestLen]

/-- Promise: an Ed25519 node id has no `04.` prefix. -/
theorem legacy_node_id_encoding (id : NodeId) (isLegacy : id.alg = .ed25519) :
    (encodeNodeId id).tagPrefix = "" := by
  simp [encodeNodeId, isLegacy]

/-- A signature's exact half byte lengths and the two cryptographic check
outcomes. The hash signature libraries are the crypto boundary. -/
structure Signature where
  edLen : Nat
  mlDsaLen : Nat
  edValid : Bool
  mlDsaValid : Bool
  deriving DecidableEq, Repr

inductive Verification where
  | ok
  | nodeMismatch
  | missingPublicKey
  | invalidLength
  | invalidSignature
  deriving DecidableEq, Repr

/-- The exact signature-length rule in `pinc_crypto::identity::verify`. -/
def signatureLengthOk (alg : IdentityAlg) (signature : Signature) : Bool :=
  match alg with
  | .ed25519 => signature.edLen == 64
  | .hybrid => signature.edLen == 64 && signature.mlDsaLen == 3309

/-- The both-halves rule for a hybrid signature. -/
def halvesOk (alg : IdentityAlg) (signature : Signature) : Bool :=
  match alg with
  | .ed25519 => signature.edValid
  | .hybrid => signature.edValid && signature.mlDsaValid

/-- `pinc_crypto::identity::verify`: exact lengths, then the algorithm's half
checks. The key length was already checked by `NodeId::matches`; keeping the
signature-length check here mirrors `verify` after node binding. -/
def verifySignature (alg : IdentityAlg) (signature : Signature) : Verification :=
  if signatureLengthOk alg signature then
    if halvesOk alg signature then .ok else .invalidSignature
  else
    .invalidLength

/-- `pinc_crypto::identity::verify_node`: `id.matches(id.alg, publicKey)` runs
first, then `verify`. A wrong key length therefore reports `nodeMismatch`, not
`invalidLength`. -/
def verifyNode (id : NodeId) (publicKey : List Nat) (signature : Signature) : Verification :=
  if id.matches id.alg publicKey then
    verifySignature id.alg signature
  else
    .nodeMismatch

/-- The input to `topics::verify_origin`: a claimed node id, an optional carried
public key, and a signature. -/
structure OriginProof where
  claimed : NodeId
  publicKey : Option (List Nat)
  signature : Signature
  deriving DecidableEq, Repr

/-- `topics::verify_origin` plus `verify_node`: keyless Ed25519 uses the node
id's bytes; a hybrid origin must carry its source key. -/
def verifyOrigin (proof : OriginProof) : Verification :=
  match proof.publicKey with
  | some publicKey => verifyNode proof.claimed publicKey proof.signature
  | none =>
      match proof.claimed.alg with
      | .ed25519 => verifyNode proof.claimed proof.claimed.bytes proof.signature
      | .hybrid => .missingPublicKey

/-- The production acceptance predicate for an origin. -/
def acceptsOrigin (proof : OriginProof) : Bool :=
  verifyOrigin proof == .ok

/-- Promise: a NodeId mismatch is checked before the signature-length check. -/
theorem mismatch_is_checked_before_length (id : NodeId) (publicKey : List Nat)
    (signature : Signature) (badLength : publicKey.length ≠ id.alg.publicKeyLen) :
    verifyNode id publicKey signature = .nodeMismatch := by
  have notMatched : id.matches id.alg publicKey = false := by
    simp [NodeId.matches, badLength]
  simp [verifyNode, notMatched]

/-- Promise: an invalid Ed25519 half fails a hybrid signature before it can be
accepted. -/
theorem invalid_ed25519_half_is_refused (publicKey : List Nat)
    (keyLen : publicKey.length = 32 + 1952) (signature : Signature)
    (invalid : signature.edValid = false) :
    acceptsOrigin { claimed := deriveNode .hybrid publicKey,
                    publicKey := some publicKey,
                    signature := signature } = false := by
  have sigNotOk : verifySignature .hybrid signature ≠ .ok := by
    unfold verifySignature signatureLengthOk halvesOk
    by_cases lengths : (signature.edLen == 64 && signature.mlDsaLen == 3309) = true
    · simp [lengths, invalid]
    · simp [lengths]
  simp [acceptsOrigin, verifyOrigin, verifyNode, NodeId.matches, deriveNode,
    digest32, IdentityAlg.publicKeyLen, keyLen, sigNotOk]

/-- Promise: an invalid ML-DSA-65 half fails a hybrid signature. -/
theorem invalid_ml_dsa_65_half_is_refused (publicKey : List Nat)
    (keyLen : publicKey.length = 32 + 1952) (signature : Signature)
    (invalid : signature.mlDsaValid = false) :
    acceptsOrigin { claimed := deriveNode .hybrid publicKey,
                    publicKey := some publicKey,
                    signature := signature } = false := by
  have sigNotOk : verifySignature .hybrid signature ≠ .ok := by
    unfold verifySignature signatureLengthOk halvesOk
    by_cases lengths : (signature.edLen == 64 && signature.mlDsaLen == 3309) = true
    · simp [lengths, invalid]
    · simp [lengths]
  simp [acceptsOrigin, verifyOrigin, verifyNode, NodeId.matches, deriveNode,
    digest32, IdentityAlg.publicKeyLen, keyLen, sigNotOk]

/-- Promise: a hybrid origin with no carried public key is refused. -/
theorem missing_hybrid_public_key_is_refused (id : NodeId) (signature : Signature)
    (isHybrid : id.alg = .hybrid) :
    verifyOrigin { claimed := id, publicKey := none, signature := signature } =
      .missingPublicKey := by
  simp [verifyOrigin, isHybrid]

/-- Promise: a carried hybrid key that does not bind to the claimed node id is
refused as a mismatch. -/
theorem mismatched_hybrid_public_key_is_refused (id : NodeId) (publicKey : List Nat)
    (signature : Signature) (doesNotMatch : id.matches id.alg publicKey = false) :
    verifyNode id publicKey signature = .nodeMismatch := by
  simp [verifyNode, doesNotMatch]

/-- Promise: a legacy origin with no carried key still verifies against its
own 32-byte node-id key when the Ed25519 half is valid. -/
theorem legacy_origin_without_key_still_verifies (publicKey : List Nat)
    (keyLen : publicKey.length = 32) (signature : Signature)
    (sigLen : signature.edLen = 64) (valid : signature.edValid = true) :
    verifyOrigin { claimed := deriveNode .ed25519 publicKey, publicKey := none,
                   signature := signature } = .ok := by
  simp [verifyOrigin, verifyNode, NodeId.matches, deriveNode, signatureLengthOk,
    halvesOk, verifySignature, IdentityAlg.publicKeyLen, keyLen, sigLen, valid]

/-- Promise: a legacy origin cannot carry a key for another node, even with a
valid signature. -/
theorem mismatched_legacy_public_key_is_refused (claimed : NodeId)
    (publicKey : List Nat) (signature : Signature)
    (doesNotMatch : claimed.matches claimed.alg publicKey = false) :
    acceptsOrigin { claimed := claimed, publicKey := some publicKey,
                    signature := signature } = false := by
  simp [acceptsOrigin, verifyOrigin, verifyNode, doesNotMatch]

/-- A hybrid identity named by two separately stored seeds. -/
structure Identity where
  ed25519Seed : Nat
  mlDsa65Seed : Nat
  deriving DecidableEq, Repr

/-- `PincIdentity::from_seeds`: both stored seeds are used as given. -/
def hybridIdentity (ed25519 mlDsa65 : Nat) : Identity :=
  { ed25519Seed := ed25519, mlDsa65Seed := mlDsa65 }

/-- Promise: two starts with the same stored pair have the same identity. -/
theorem same_seeds_same_identity (firstEd firstMl secondEd secondMl : Nat)
    (sameEd : firstEd = secondEd) (sameMl : firstMl = secondMl) :
    hybridIdentity firstEd firstMl = hybridIdentity secondEd secondMl := by
  cases sameEd
  cases sameMl
  rfl

/-- Promise: changing only the ML-DSA-65 seed changes the identity. -/
theorem different_ml_dsa_seed_different_identity (ed firstMl secondMl : Nat)
    (different : firstMl ≠ secondMl) :
    hybridIdentity ed firstMl ≠ hybridIdentity ed secondMl := by
  intro same
  simp [hybridIdentity] at same
  exact different same

/-- Promise: the ML-DSA-65 seed is the stored one, whatever the Ed25519 seed. -/
theorem independent_ml_dsa_seed_is_kept (ed mlDsa65 : Nat) :
    (hybridIdentity ed mlDsa65).mlDsa65Seed = mlDsa65 := by
  rfl

end PincHybridIdentity
