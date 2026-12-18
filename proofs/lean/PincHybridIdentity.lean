/-!
# PincHybridIdentity: hybrid and legacy origin acceptance

The story in plain words: a node starts from two independently stored peer
seeds, one Ed25519 seed and one ML-DSA-65 seed. Together they name a hybrid
identity. A hybrid peer proves that identity with two signatures and a public
key bound to its tagged node id. An older peer has an untagged Ed25519 node
id, whose bytes are the public key, and proves an origin with the Ed25519 half
alone. If it carries a public key, that key must still bind to the claimed
node id; only an absent key uses the node-id fallback.

What must never happen: a hybrid proof is accepted when either signature half
is invalid, when its source public key is missing, or when that key does not
bind to the claimed node id. What must also hold: starting twice from the same
stored seed pair names the same hybrid identity, while changing only the
ML-DSA-65 seed names a different identity.

Rust anchors: `crates/database/pinc/src/identity.rs` `PincIdentity::from_seeds`,
`hybrid_seed`, `peer_id_from_seeds`; `crates/database/pinc/src/serve.rs` `verify_signed_sender`;
`crates/database/pinc/src/topics.rs` `authenticate_origin`, `verify_origin`.
The same acceptance law applies to `local_link/proof.rs` `Handshake::check`:
legacy proofs use the node ID as their key, while hybrid proofs carry the
full key and call `pinc_crypto::verify_node` for binding and both signatures.
The temporal transcript law is `ProximityLinkHandshake.tla`; its nodes stand
for complete algorithm-tagged IDs, not just the 32-byte digest.
-/

namespace PincHybridIdentity

-- The two origin forms accepted by a current node.
inductive OriginKind where
  -- An untagged Ed25519 node id from an older node.
  | legacyEd25519
  -- A tagged hybrid node id.
  | hybrid
  deriving DecidableEq

-- One claimed origin proof and the facts the receiver checks.
structure OriginProof where
  -- Whether the origin claims the legacy or hybrid form.
  kind : OriginKind
  -- The Ed25519 signature half verifies.
  ed25519 : Bool
  -- The ML-DSA-65 signature half verifies.
  mlDsa65 : Bool
  -- The origin carries SourcePublicKey (required only for hybrid origins).
  publicKeyPresent : Bool
  -- The carried public key binds to the claimed node id.
  keyMatchesNode : Bool
  deriving DecidableEq

-- The two checks a receiver can enable. Both are enabled in production.
structure Checks where
  -- Check the Ed25519 half.
  ed25519 : Bool
  -- Check the ML-DSA-65 half.
  mlDsa65 : Bool

-- A receiver accepts a legacy origin with its Ed25519 half, and a hybrid
-- origin only with both halves, its source key present, and that key bound to
-- the claimed node id.
def acceptsOrigin (checks : Checks) (proof : OriginProof) : Bool :=
  match proof.kind with
  | .legacyEd25519 =>
      checks.ed25519 && proof.ed25519 && (!proof.publicKeyPresent || proof.keyMatchesNode)
  | .hybrid =>
      checks.ed25519 && checks.mlDsa65 && proof.ed25519 && proof.mlDsa65
        && proof.publicKeyPresent && proof.keyMatchesNode

-- A hybrid identity named by two independently stored seed halves.
structure Identity where
  -- The stored Ed25519 seed half.
  ed25519Seed : Nat
  -- The separately generated and stored ML-DSA-65 seed half.
  mlDsa65Seed : Nat
  deriving DecidableEq

-- The identity keeps both stored seed halves as given.
def hybridIdentity (ed25519 mlDsa65 : Nat) : Identity :=
  { ed25519Seed := ed25519, mlDsa65Seed := mlDsa65 }

-- Both production checks are enabled.
def productionChecks : Checks :=
  { ed25519 := true, mlDsa65 := true }

-- An invalid Ed25519 half is refused for a hybrid origin.
theorem invalid_ed25519_half_is_refused (proof : OriginProof)
    (kind : proof.kind = .hybrid) (invalid : proof.ed25519 = false) :
    acceptsOrigin productionChecks proof = false := by
  simp [acceptsOrigin, productionChecks, kind, invalid]

-- An invalid ML-DSA-65 half is refused for a hybrid origin.
theorem invalid_ml_dsa_65_half_is_refused (proof : OriginProof)
    (kind : proof.kind = .hybrid) (invalid : proof.mlDsa65 = false) :
    acceptsOrigin productionChecks proof = false := by
  simp [acceptsOrigin, productionChecks, kind, invalid]

-- A hybrid origin without its source public key is refused.
theorem missing_hybrid_public_key_is_refused (proof : OriginProof)
    (kind : proof.kind = .hybrid) (missing : proof.publicKeyPresent = false) :
    acceptsOrigin productionChecks proof = false := by
  simp [acceptsOrigin, productionChecks, kind, missing]

-- A hybrid origin whose source public key names another node is refused.
theorem mismatched_hybrid_public_key_is_refused (proof : OriginProof)
    (kind : proof.kind = .hybrid) (mismatch : proof.keyMatchesNode = false) :
    acceptsOrigin productionChecks proof = false := by
  simp [acceptsOrigin, productionChecks, kind, mismatch]

-- An accepted legacy origin has a valid Ed25519 half and needs no hybrid key.
theorem legacy_origin_uses_ed25519_half (proof : OriginProof)
    (accepted : acceptsOrigin productionChecks proof = true)
    (kind : proof.kind = .legacyEd25519) : proof.ed25519 = true := by
  simp [acceptsOrigin, productionChecks, kind] at accepted
  exact accepted.1

-- A legacy origin cannot carry a key for a different node, even with a valid signature.
theorem mismatched_legacy_public_key_is_refused (proof : OriginProof)
    (kind : proof.kind = .legacyEd25519) (present : proof.publicKeyPresent = true)
    (mismatch : proof.keyMatchesNode = false) :
    acceptsOrigin productionChecks proof = false := by
  -- The carried key prevents fallback and fails the binding check.
  simp [acceptsOrigin, productionChecks, kind, present, mismatch]

-- A legacy origin with no carried key still uses its own node-id bytes as the key.
theorem legacy_origin_without_key_still_verifies (proof : OriginProof)
    (kind : proof.kind = .legacyEd25519) (missing : proof.publicKeyPresent = false)
    (valid : proof.ed25519 = true) : acceptsOrigin productionChecks proof = true := by
  -- No carried key means no separate key binding is needed.
  simp [acceptsOrigin, productionChecks, kind, missing, valid]

-- Two starts with the same stored seed pair give the same hybrid identity.
theorem same_seeds_same_identity (firstEd firstMl secondEd secondMl : Nat)
    (sameEd : firstEd = secondEd) (sameMl : firstMl = secondMl) :
    hybridIdentity firstEd firstMl = hybridIdentity secondEd secondMl := by
  cases sameEd
  cases sameMl
  rfl

-- Keeping the same Ed25519 seed but changing the ML-DSA-65 seed changes the
-- hybrid identity.
theorem different_ml_dsa_seed_different_identity (ed firstMl secondMl : Nat)
    (different : firstMl ≠ secondMl) :
    hybridIdentity ed firstMl ≠ hybridIdentity ed secondMl := by
  intro same
  simp [hybridIdentity] at same
  exact different same

-- The ML-DSA-65 half is stored independently, not copied from the Ed25519 seed.
theorem independent_ml_dsa_seed_is_kept (ed mlDsa65 : Nat) :
    (hybridIdentity ed mlDsa65).mlDsa65Seed = mlDsa65 := by
  rfl

end PincHybridIdentity
