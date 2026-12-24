/-!
# HybridSignature: an Ed25519 + ML-DSA-65 signature needs both halves

The story, in plain words. A hybrid identity has one Ed25519 key and one
ML-DSA-65 key. It signs a payload by signing one domain-separated input with
both keys and concatenating the two signatures. A verifier accepts the
composite signature only when it checks both halves and both halves verify.

What must never happen: a signature is accepted when its Ed25519 half is
invalid or its ML-DSA-65 half is invalid. What must also hold: the fixed
composite encodings have room for both halves, and both halves receive the
same domain-separated input so neither is a plain signature over the payload.

Rust anchors:
* crates/foundation/crypto/src/keys/hybrid.rs `Ed25519MlDsa65PrivateKey::sign`,
  `Ed25519MlDsa65PublicKey::verify`, and `hybrid_signing_input`.
* crates/foundation/crypto/src/types.rs key and signature size constants.

The cryptographic primitives themselves are the assumed unforgeability
boundary; this model proves the composite acceptance rule around them.
-/

namespace HybridSignature

-- The fixed domain prefix both signature halves sign before the payload.
def domainPrefix : List Char :=
  -- The prefix is ASCII and ends before the terminating zero byte.
  "DefraDB Ed25519+ML-DSA-65 composite signature v1".toList

-- The exact bytes prefixed to every signed payload.
def domainBytes : List Nat :=
  -- The ASCII prefix followed by the NUL terminator in the Rust constant.
  domainPrefix.map Char.toNat ++ [0]

-- The exact message both halves sign: domain bytes followed by the payload.
def signingInput (payload : List Nat) : List Nat :=
  -- Prefixing keeps a plain signature over payload from being a hybrid half.
  domainBytes ++ payload

-- Promise: the composite signs the domain bytes before the payload.
theorem signing_input_is_domain_separated (payload : List Nat) :
    signingInput payload = domainBytes ++ payload := by
  -- The definition is exactly the domain bytes followed by the payload.
  rfl

-- The supported signature algorithms in this family.
inductive Algorithm where
  -- Ed25519 alone.
  | ed25519
  -- FIPS 204 ML-DSA-65 alone.
  | mlDsa65
  -- Ed25519 followed by ML-DSA-65.
  | hybrid
  deriving DecidableEq

-- The encoded public-key length for one algorithm.
def publicKeyLength : Algorithm → Nat
  -- Each encoding concatenates its fixed component public keys.
  | .ed25519 => 32
  | .mlDsa65 => 1952
  | .hybrid => 32 + 1952

-- The encoded signature length for one algorithm.
def signatureLength : Algorithm → Nat
  -- Each encoding concatenates its fixed component signatures.
  | .ed25519 => 64
  | .mlDsa65 => 3309
  | .hybrid => 64 + 3309

-- Promise: the hybrid composite has its exact public-key and signature sizes.
theorem hybrid_encodings_fit :
    publicKeyLength .hybrid = 1984 ∧ signatureLength .hybrid = 3373 := by
  -- Evaluate both fixed arithmetic expressions.
  decide

-- Whether the verifier checks each half. Production enables both.
structure Checks where
  -- Check the Ed25519 signature half.
  checkEd25519 : Bool
  -- Check the ML-DSA-65 signature half.
  checkMlDsa65 : Bool
  deriving DecidableEq

-- What the cryptographic primitives report for each half.
structure Halves where
  -- The Ed25519 half verifies over the signing input.
  ed25519Valid : Bool
  -- The ML-DSA-65 half verifies over the signing input.
  mlDsa65Valid : Bool
  deriving DecidableEq

-- A hybrid signature is accepted exactly when both enabled checks pass.
def accepts (checks : Checks) (halves : Halves) : Bool :=
  -- Conjunction means one invalid or unchecked half cannot be accepted.
  checks.checkEd25519 && checks.checkMlDsa65 && halves.ed25519Valid
    && halves.mlDsa65Valid

-- The checks production verification enables.
def productionChecks : Checks :=
  -- Both signature halves are mandatory.
  { checkEd25519 := true, checkMlDsa65 := true }

-- Promise: two valid halves pass production verification.
theorem valid_hybrid_accepted (halves : Halves)
    (ed25519 : halves.ed25519Valid = true)
    (mlDsa65 : halves.mlDsa65Valid = true) :
    accepts productionChecks halves = true := by
  -- Substitute the two valid halves and evaluate both enabled checks.
  simp [accepts, productionChecks, ed25519, mlDsa65]

-- Promise: an invalid Ed25519 half is always refused in production.
theorem invalid_ed25519_half_refused (halves : Halves)
    (invalid : halves.ed25519Valid = false) :
    accepts productionChecks halves = false := by
  -- The invalid Ed25519 conjunct makes acceptance false.
  simp [accepts, productionChecks, invalid]

-- Promise: an invalid ML-DSA-65 half is always refused in production.
theorem invalid_ml_dsa_65_half_refused (halves : Halves)
    (invalid : halves.mlDsa65Valid = false) :
    accepts productionChecks halves = false := by
  -- The invalid ML-DSA-65 conjunct makes acceptance false.
  simp [accepts, productionChecks, invalid]

-- Promise: acceptance implies both signature halves verified.
theorem accepted_requires_both_halves (halves : Halves)
    (accepted : accepts productionChecks halves = true) :
    halves.ed25519Valid = true ∧ halves.mlDsa65Valid = true := by
  -- Unfold acceptance and split the conjunction.
  simp [accepts, productionChecks] at accepted
  exact accepted

-- Rust signs the same binary payload and checks the four possible pairs of results.
def contract : List String :=
  -- Decimal bytes preserve the terminating zero through the JSON vocabulary.
  [String.intercalate "," ((signingInput [0, 255]).map toString),
   -- Check the total sizes of the public key and signature.
   toString (publicKeyLength .hybrid), toString (signatureLength .hybrid)] ++
  -- A row gives the two primitive results and the decision the verifier owes.
  [false, true].flatMap fun ed =>
    -- Include both outcomes of the second check for each outcome of the first.
    [false, true].map fun ml =>
      -- Compute the expected result from the same definition the theorems use.
      s!"{ed},{ml},{accepts productionChecks ⟨ed, ml⟩}"

end HybridSignature
