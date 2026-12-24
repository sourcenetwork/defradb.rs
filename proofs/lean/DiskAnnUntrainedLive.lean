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

end DiskAnnUntrainedLive
