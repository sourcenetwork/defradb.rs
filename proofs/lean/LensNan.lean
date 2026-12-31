/-!
A lens can inspect an arithmetic NaN's bits before writing JSON. Different
machines may otherwise choose different signs and payloads. The engine asks
Wasmtime to replace these results with its positive quiet NaN.
Rust owner: crates/foundation/lens/src/engine/shared.rs base_config, LensEngine::new.
This proves the representation contract, not Cranelift's implementation of it.
The production-engine regression and testo scenario check that external boundary.
-/
namespace LensNan

-- A NaN's observable fields; its exponent is always the all-ones exponent.
structure Nan where
  negative : Bool -- The sign is observable through reinterpretation.
  quiet : Bool -- Canonical arithmetic NaNs have the quiet bit set.
  payload : Nat -- Payload bits exclude the quiet bit.
  deriving DecidableEq

-- The requested result discards the machine's choice of sign and payload.
def canonical : Nan := ⟨false, true, 0⟩

-- This is the compiler option's promised operation, not a host-side rewrite.
def normalize (_input : Nan) : Nan := canonical

-- Put the sign, all-ones exponent, quiet bit and payload into their bit positions.
def encode (exponentBits payloadBits : Nat) (nan : Nan) : Nat :=
  -- The sign is above the exponent and the whole significand.
  (if nan.negative then 2 ^ (exponentBits + payloadBits + 1) else 0) +
  -- The exponent precedes the quiet bit and the payload.
  (2 ^ exponentBits - 1) * 2 ^ (payloadBits + 1) +
  -- The quiet bit is immediately above the payload.
  (if nan.quiet then 2 ^ payloadBits else 0) + nan.payload

-- Every machine's arithmetic NaN has the same observable fields afterwards.
theorem machine_independent (left right : Nan) : normalize left = normalize right := by
  rfl -- Both results are the requested constant.

-- Canonicalizing a result twice cannot change it again.
theorem idempotent (input : Nan) : normalize (normalize input) = normalize input := by
  rfl -- The replacement is already canonical.

-- The sign, quiet bit and payload all satisfy the promised representation.
theorem fields (input : Nan) :
    (normalize input).negative = false ∧ (normalize input).quiet = true ∧
      (normalize input).payload = 0 := by
  simp [normalize, canonical] -- Each field is fixed independently of the original bits.

-- The binary64 hex string the integration lens emits is this exact value.
theorem binary64_bits (input : Nan) :
    encode 11 51 (normalize input) = 0x7ff8000000000000 := by
  change encode 11 51 canonical = 0x7ff8000000000000 -- Remove the discarded input.
  decide -- Evaluate exponent and quiet-bit placement without floating arithmetic.

-- The binary32 representation follows the same rule at its own width.
theorem binary32_bits (input : Nan) : encode 8 22 (normalize input) = 0x7fc00000 := by
  change encode 8 22 canonical = 0x7fc00000 -- Remove the discarded input.
  decide -- Evaluate the corresponding smaller bit layout.

end LensNan
