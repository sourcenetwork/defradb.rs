/-!
A peer sends a wrapped document key. The first byte is the envelope version.
The next 1088 bytes are the ML-KEM-768 ciphertext. The rest is the encrypted
record and its authentication tag. The reader must recover the exact body from
a version 1 envelope, refuse any other version, and refuse a body too short to
hold the ML-KEM ciphertext and record authentication tag.

Rust anchors: `crates/foundation/crypto/src/encryption/hybrid_ecies.rs`,
`split_envelope`.
-/

namespace HybridKmsEnvelope

-- The first byte from a version 1 sender.
def version : UInt8 := 1

-- The wire encoding starts with the version and then the body.
def encode (body : List UInt8) : List UInt8 :=
  version :: body

-- The ML-KEM-768 ciphertext occupies 1088 bytes at the start of the body.
def kemCiphertextSize : Nat := 1088

-- The record authentication tag occupies 32 bytes at the end of the body.
def hmacSize : Nat := 32

-- A body must at least hold the ciphertext and authentication tag.
def minimumBodyLength : Nat := kemCiphertextSize + hmacSize

-- Check the version and minimum length before returning the body to the record reader.
def decode : List UInt8 → Option (List UInt8)
  | [] => none
  | tag :: body =>
      if tag = version ∧ body.length ≥ minimumBodyLength then some body else none

-- A version 1 sender and reader agree on each byte in the body.
theorem decode_encode (body : List UInt8) (h : body.length ≥ minimumBodyLength) :
    decode (encode body) = some body := by
  simp [decode, encode, h]

-- A reader never gives another version's body to the record reader.
theorem other_version_refused (tag : UInt8) (body : List UInt8) (h : tag ≠ version) :
    decode (tag :: body) = none := by
  simp [decode, h]

-- A version 1 envelope shorter than the ciphertext and tag is refused.
theorem short_body_refused (body : List UInt8) (h : body.length < minimumBodyLength) :
    decode (version :: body) = none := by
  simp [decode, h, Nat.not_le.mpr h]

end HybridKmsEnvelope
