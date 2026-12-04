/-!
A peer sends a wrapped document key. The first byte is the envelope version.
The next 1088 bytes are the ML-KEM-768 ciphertext. The rest is the encrypted
record and its authentication tag. The reader must recover the exact body
from a version 1 envelope and refuse any other version.

Rust anchors: `crates/foundation/crypto/src/encryption/hybrid_ecies.rs`,
`split_envelope`.
-/

namespace HybridKmsEnvelope

-- The first byte from a version 1 sender.
def version : UInt8 := 1

-- The wire encoding starts with the version and then the body.
def encode (body : List UInt8) : List UInt8 :=
  version :: body

-- Check the version before returning the body to the record reader.
def decode : List UInt8 → Option (List UInt8)
  | [] => none
  | tag :: body => if tag = version then some body else none

-- A version 1 sender and reader agree on each byte in the body.
theorem decode_encode (body : List UInt8) : decode (encode body) = some body := by
  simp [decode, encode]

-- A reader never gives another version's body to the record reader.
theorem other_version_refused (tag : UInt8) (body : List UInt8) (h : tag ≠ version) :
    decode (tag :: body) = none := by
  simp [decode, h]

end HybridKmsEnvelope
