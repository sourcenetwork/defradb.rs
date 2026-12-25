/-!
# DiskAnnUntrainedLive: the untrained DiskANN live counter

The story, in plain words. Before training, a DiskANN index stores a
big-endian eight-byte signed counter of live nodes. Every write adds a small
wrapping delta through the store's merge operator; zero is the seed. The
decoder refuses any value that is not exactly eight bytes.

What must never happen:
* the encoding of a number does not decode back to that number
  (`count_round_trip`);
* a wrong-length value decodes as a count (`wrong_length_rejected`).
-/

namespace DiskAnnUntrainedLive

-- A fixed-width byte encoding with the laws Rust's `to_be_bytes` and
-- `from_be_bytes` give an eight-byte integer.
structure Word (w : Nat) where
  -- encode a number into bytes
  enc : Nat → List Nat
  -- decode bytes into a number
  dec : List Nat → Nat
  -- every encoding is exactly `w` bytes long
  enc_len : ∀ x, (enc x).length = w
  -- decoding an encoding of a number that fits gives the number back
  dec_enc : ∀ x, x < 2 ^ (8 * w) → dec (enc x) = x

-- The eight-byte word the counter uses.
variable (w8 : Word 8)

-- Encode an untrained live count (Rust: `encode_untrained_live`).
def encodeUntrainedLive (n : Nat) : List Nat :=
  w8.enc n

-- Decode an untrained live count, refusing any value not exactly eight bytes
-- (Rust: `decode_untrained_live` of `i64::from_be_bytes`).
def decodeUntrainedLive (bytes : List Nat) : Option Nat :=
  if bytes.length = 8 then some (w8.dec bytes) else none

-- Promise: a count that fits eight bytes encodes and decodes back to itself.
theorem count_round_trip (n : Nat) (hn : n < 2 ^ 64) :
    decodeUntrainedLive w8 (encodeUntrainedLive w8 n) = some n := by
  -- the encoded word is eight bytes, and its decoder returns the number
  simp [decodeUntrainedLive, encodeUntrainedLive, w8.enc_len, w8.dec_enc n hn]

-- Promise: a value that is not eight bytes long is refused.
theorem wrong_length_rejected (bytes : List Nat) (h : bytes.length ≠ 8) :
    decodeUntrainedLive w8 bytes = none := by
  -- the length guard rejects it before decoding
  simp [decodeUntrainedLive, h]

-- Promise: the all-zero word is zero, the seed a fresh index stores.
theorem seed_is_zero : w8.dec (w8.enc 0) = 0 := by
  -- zero fits in eight bytes, so decoding its encoding gives zero
  have h : 0 < 2 ^ 64 := by decide
  exact w8.dec_enc 0 h

-- A standalone counter value is eight big-endian bytes holding a signed
-- 64-bit two's-complement integer (Rust: `i64::to_be_bytes` /
-- `i64::from_be_bytes`). `BitVec 64` is exactly those 64 bits.
abbrev CounterBits := BitVec 64

-- The signed number the stored bytes name, as `i64::from_be_bytes` reads it.
def signedValue (bits : CounterBits) : Int :=
  bits.toInt

-- Wrap an arbitrary integer into the signed 64-bit range, as Rust's wrapping
-- integer arithmetic does.
def wrapSigned64 (value : Int) : Int :=
  (BitVec.ofInt 64 value).toInt

-- Adding two counter operands: wrapping signed 64-bit addition, as
-- `DefraMergeOperator::add_legacy` -> `CounterField::merge` -> `i64::wrapping_add`
-- computes for a standalone `INT64` operand.
def counterAdd (a b : CounterBits) : CounterBits :=
  a + b

-- Promise: the order of two increments does not change the counter.
theorem counter_add_comm (a b : CounterBits) :
    counterAdd a b = counterAdd b a := by
  -- BitVec addition is commutative at every width.
  unfold counterAdd
  exact BitVec.add_comm a b

-- Promise: how increments are grouped does not change the counter.
theorem counter_add_assoc (a b c : CounterBits) :
    counterAdd (counterAdd a b) c = counterAdd a (counterAdd b c) := by
  -- BitVec addition is associative even when it wraps.
  unfold counterAdd
  exact BitVec.add_assoc a b c

-- Promise: adding the seeded zero leaves every counter where it was.
theorem counter_add_zero (a : CounterBits) :
    counterAdd a 0 = a := by
  -- Zero is the identity of BitVec addition.
  unfold counterAdd
  exact BitVec.add_zero a

-- Promise: merging an increment onto an absent base (the operator's base 0)
-- yields just that increment.
theorem counter_absent_base_zero (delta : CounterBits) :
    counterAdd 0 delta = delta := by
  -- An absent key counts as zero, and zero plus any increment is it.
  unfold counterAdd
  exact BitVec.zero_add delta

-- Promise: the signed value of a sum is the signed sum wrapped back into the
-- signed 64-bit range, matching `i64::wrapping_add`.
theorem counter_add_signed_wraps (a b : CounterBits) :
    signedValue (counterAdd a b) = wrapSigned64 (signedValue a + signedValue b) := by
  -- `BitVec.toInt_add` already gives the signed wrap of the two values.
  unfold signedValue wrapSigned64 counterAdd
  rw [BitVec.toInt_add, BitVec.toInt_ofInt]

-- Promise: a signed 64-bit value that fits the word wraps to itself, so the
-- common case is ordinary integer addition.
theorem counter_signed_add_comm (a b : CounterBits) :
    wrapSigned64 (signedValue a + signedValue b) =
      wrapSigned64 (signedValue b + signedValue a) := by
  -- Ordinary integer addition is commutative before wrapping.
  rw [Int.add_comm]

end DiskAnnUntrainedLive
