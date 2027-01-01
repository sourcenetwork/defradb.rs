/-!
A signer names its algorithm in a block or bearer header and names its
public key type in the DID prefix. A reader chooses the appropriate
decoder from that name. ML-DSA-65 and its Ed25519 composite have their
own identifiers so the reader recovers those algorithms, and existing
identifiers keep their meaning.

Rust owners:
* crates/foundation/crypto/src/did/mod.rs create_did_key and parse_did_key.
* crates/foundation/defra-core/src/ipld/to_ipld.rs and from_ipld.rs encode
  and decode the signature header's type.
* crates/building-blocks/identity/src/token/mod.rs from_token dispatches
  JWT verification by the same algorithm strings.
* crates/foundation/crypto/src/keys/hybrid.rs defines the composite key and
  signature encodings.

The model checks the identifiers after the surrounding varint, multibase,
DAG-CBOR or JSON parser has read them.
-/

namespace Cid.SignatureWire

-- One choice of signing algorithm.
inductive Algorithm where
  -- Ed25519.
  | ed25519
  -- ECDSA on secp256k1.
  | secp256k1
  -- ECDSA on P-256.
  | p256
  -- BLS12-381 with the public key included in the signed message.
  | bls
  -- FIPS 204 ML-DSA-65.
  | mlDsa65
  -- Composite Ed25519 + FIPS 204 ML-DSA-65.
  | ed25519MlDsa65
  deriving DecidableEq

-- The identifier written before the public key in a DID.
def didCodec : Algorithm → Nat
  | .ed25519 => 0xed    -- Ed25519 public key.
  | .secp256k1 => 0xe7  -- secp256k1 public key.
  | .p256 => 0x1200     -- P-256 public key.
  | .bls => 0xea        -- BLS12-381 G1 public key.
  | .mlDsa65 => 0x1211  -- ML-DSA-65 public key.
  | .ed25519MlDsa65 => 0x300001 -- Private-use composite public key codec.

-- The identifier written in a block or JWT signature header.
def header : Algorithm → String
  | .ed25519 => "EdDSA"     -- Ed25519 signature.
  | .secp256k1 => "ES256K"  -- secp256k1 signature.
  | .p256 => "ES256"        -- P-256 signature.
  | .bls => "BLS_AUG_V1"    -- Augmented BLS signature.
  | .mlDsa65 => "ML-DSA-65" -- ML-DSA-65 signature.
  | .ed25519MlDsa65 => "EdDSA-MLDSA65" -- Composite signature header.

-- All public key algorithms that DefraDB can read.
def algorithms : List Algorithm :=
  -- One occurrence of each algorithm.
  [.ed25519, .secp256k1, .p256, .bls, .mlDsa65, .ed25519MlDsa65]

-- Recover the algorithm whose wire identifier equals the one read.
def readIdentifier {Value : Type} [BEq Value] (encode : Algorithm → Value)
    (wire : Value) : Option Algorithm :=
  -- Find the first registered algorithm that writes this identifier.
  algorithms.find? (fun algorithm => encode algorithm == wire)

-- Promise: reading any algorithm's DID prefix recovers that same algorithm.
theorem did_roundtrip (algorithm : Algorithm) :
    readIdentifier didCodec (didCodec algorithm) = some algorithm := by
  -- Check each named prefix against the full list of names.
  cases algorithm <;> decide

-- Promise: reading any algorithm's signature header recovers that same algorithm.
theorem header_roundtrip (algorithm : Algorithm) :
    readIdentifier header (header algorithm) = some algorithm := by
  -- Check each header string against the full list of names.
  cases algorithm <;> decide

end Cid.SignatureWire
