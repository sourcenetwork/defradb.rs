import DefraConvergence.LocalState

/-!
# DiskAnnUntrainedLive: the untrained DiskANN live counter

The story, in plain words. Before training, a DiskANN index stores a
big-endian eight-byte signed counter of live nodes. Every write adds a small
wrapping delta through the store's merge operator; zero is the seed. The
decoder refuses any value that is not exactly eight bytes.

What must never happen:
* the encoding of a number does not decode back to that number
  (`count_round_trip`, `signed_count_round_trip`);
* a wrong-length value decodes as a count (`wrong_length_rejected`);
* a negative count, or a count no scan confirmed, starts training
  (`negative_count_never_trains`, `enough_means_scanned`);
* a standalone `INT64` operand run folds differently by grouping
  (`counter_foldl_append`);
* a signed sum that fits in 64 bits is wrapped wrong (`wrapSigned64_of_in_range`,
  `counter_add_exact`).

The Rust this models:
* `crates/database/db/src/index/vector/engine/diskann/codec.rs`
  `encode_untrained_live` / `decode_untrained_live` write and read the
  eight-byte `i64::to_be_bytes` / `i64::from_be_bytes` count, modelled byte by
  byte over `CounterBits := BitVec 64`, the 64 two's-complement bits a merge
  operand holds too. `counter_bits_round_trip` connects the signed value back
  to those bits, and `counter_add_toNat` identifies `counterAdd` with the
  `DefraConvergence.word64Add` law.
* `crates/database/db/src/index/vector/engine/diskann/build.rs`
  `live_count_at_least` is `liveCountAtLeast`.
* `crates/engine/storage/src/backends/regolith/merge/mod.rs`
  `DefraMergeOperator::add_legacy` and `full_merge` fold standalone `INT64`
  operands through `CounterField::merge` as wrapping signed addition;
  `counter_foldl_append` and `counter_foldl_cons` are the fold laws for that
  operand run.
-/

namespace DiskAnnUntrainedLive

-- A standalone counter value is eight big-endian bytes holding a signed
-- 64-bit two's-complement integer (Rust: `i64::to_be_bytes` /
-- `i64::from_be_bytes`). `BitVec 64` is exactly those 64 bits.
abbrev CounterBits := BitVec 64

-- The signed number the stored bytes name, as `i64::from_be_bytes` reads it.
def signedValue (bits : CounterBits) : Int :=
  bits.toInt

-- Encoding the signed value back into the eight-byte word's bits recovers the
-- stored operand (Rust: `i64::from_be_bytes(bytes).to_be_bytes()`).
theorem counter_bits_round_trip (bits : CounterBits) :
    BitVec.ofInt 64 (signedValue bits) = bits := by
  -- two's-complement decode then encode is the identity on the 64 bits
  unfold signedValue
  exact BitVec.ofInt_toInt

-- The untrained live count as its value is stored: eight bytes, the most
-- significant first (Rust: `encode_untrained_live`, `i64::to_be_bytes`).
def encodeUntrainedLive (bits : CounterBits) : List (BitVec 8) :=
  [ bits.extractLsb' 56 8, bits.extractLsb' 48 8  -- the top two bytes
  , bits.extractLsb' 40 8, bits.extractLsb' 32 8  -- the next two
  , bits.extractLsb' 24 8, bits.extractLsb' 16 8  -- the next two
  , bits.extractLsb' 8 8, bits.extractLsb' 0 8 ]  -- the lowest two

-- Read a stored count back: exactly eight bytes are glued together, the first
-- one on top; any other length is refused (Rust: `decode_untrained_live`,
-- whose `try_into` takes only eight bytes, then `i64::from_be_bytes`).
def decodeUntrainedLive : List (BitVec 8) → Option CounterBits
  | [a, b, c, d, e, f, g, h] =>
      some ((a ++ b ++ c ++ d ++ e ++ f ++ g ++ h : BitVec (8+8+8+8+8+8+8+8)))
  | _ => none

-- Promise: any stored count, negative ones included, decodes back to itself.
theorem count_round_trip (bits : CounterBits) :
    decodeUntrainedLive (encodeUntrainedLive bits) = some bits := by
  -- it is enough that every one of the 64 bits comes back
  simp only [decodeUntrainedLive, encodeUntrainedLive, Option.some.injEq]
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  simp only [BitVec.getLsbD_append, BitVec.getLsbD_extractLsb']
  repeat' split
  all_goals (rw [decide_eq_true (by omega), Bool.true_and]; congr 1; omega)

-- Promise: so a signed 64-bit count reads back as the same number, a count
-- below zero too.
theorem signed_count_round_trip (count : Int)
    (hlo : -(2 ^ 63) ≤ count) (hhi : count < 2 ^ 63) :
    (decodeUntrainedLive (encodeUntrainedLive (BitVec.ofInt 64 count))).map signedValue
      = some count := by
  -- the bits come back, and a number that fits 64 bits is what they name
  rw [count_round_trip]
  simp only [Option.map_some', signedValue, Option.some.injEq]
  exact BitVec.toInt_ofInt_eq_self (by decide) hlo hhi

-- Promise: a value that is not eight bytes long is refused.
theorem wrong_length_rejected (bytes : List (BitVec 8)) (h : bytes.length ≠ 8) :
    decodeUntrainedLive bytes = none := by
  -- only a list of exactly eight bytes takes the first case
  unfold decodeUntrainedLive
  split
  · simp at h
  · rfl

-- Promise: eight zero bytes, the seed a fresh index stores, read as zero.
theorem seed_is_zero :
    (decodeUntrainedLive (List.replicate 8 0#8)).map signedValue = some 0 := by
  -- a computation on fixed bytes
  decide

-- Whether the index holds at least `wanted` live vectors (Rust:
-- `live_count_at_least`). `scan` is what the bounded scan answers; only a
-- count that is not negative and not below `wanted` asks it.
def liveCountAtLeast (live : CounterBits) (wanted : Nat) (scan : Bool) : Bool :=
  if signedValue live < 0 then false                -- `u64::try_from` fails
  else if (signedValue live).toNat < wanted then false  -- too few: no scan
  else scan                                         -- enough on paper: count

-- Promise: a negative count never says there are enough vectors to train on,
-- whatever the scan would say.
theorem negative_count_never_trains (live : CounterBits) (wanted : Nat) (scan : Bool)
    (h : signedValue live < 0) : liveCountAtLeast live wanted scan = false := by
  -- the first case answers
  simp [liveCountAtLeast, h]

-- Promise: when the answer is yes, the scan said so: the counter alone never
-- starts training.
theorem enough_means_scanned (live : CounterBits) (wanted : Nat) (scan : Bool)
    (h : liveCountAtLeast live wanted scan = true) : scan = true := by
  -- the other two cases answer no
  unfold liveCountAtLeast at h
  split at h
  · cases h
  · split at h
    · cases h
    · exact h

-- Wrap an arbitrary integer into the signed 64-bit range, as Rust's wrapping
-- integer arithmetic does.
def wrapSigned64 (value : Int) : Int :=
  (BitVec.ofInt 64 value).toInt

-- Adding two counter operands: wrapping signed 64-bit addition, as
-- `DefraMergeOperator::add_legacy` -> `CounterField::merge` -> `i64::wrapping_add`
-- computes for a standalone `INT64` operand.
def counterAdd (a b : CounterBits) : CounterBits :=
  a + b

-- The same addition seen as an unsigned `Nat` modulo 2^64, matching the
-- existing `DefraConvergence.word64Add` counter law.
theorem counter_add_toNat (a b : CounterBits) :
    (counterAdd a b).toNat = DefraConvergence.word64Add a.toNat b.toNat := by
  -- both sides reduce to `(a.toNat + b.toNat) % 2^64`
  unfold counterAdd DefraConvergence.word64Add DefraConvergence.word64Modulus
  rw [BitVec.toNat_add]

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
theorem wrapSigned64_of_in_range (value : Int)
    (hlo : -(2 ^ 63) ≤ value) (hhi : value < 2 ^ 63) :
    wrapSigned64 value = value := by
  -- `BitVec.toInt_ofInt_eq_self` says an in-range integer is fixed by the wrap.
  unfold wrapSigned64
  exact BitVec.toInt_ofInt_eq_self (by decide) hlo hhi

-- Promise: when the sum of two signed operands fits in 64 bits, the counter
-- addition is exact ordinary integer addition.
theorem counter_add_exact (a b : CounterBits)
    (hlo : -(2 ^ 63) ≤ signedValue a + signedValue b)
    (hhi : signedValue a + signedValue b < 2 ^ 63) :
    signedValue (counterAdd a b) = signedValue a + signedValue b := by
  -- wrap the signed sum, which is itself when it is in range
  rw [counter_add_signed_wraps, wrapSigned64_of_in_range _ hlo hhi]

-- Promise: a signed 64-bit value that fits the word wraps to itself, so the
-- common case is ordinary integer addition (commutative form).
theorem counter_signed_add_comm (a b : CounterBits) :
    wrapSigned64 (signedValue a + signedValue b) =
      wrapSigned64 (signedValue b + signedValue a) := by
  -- Ordinary integer addition is commutative before wrapping.
  rw [Int.add_comm]

-- Promise: folding a run of standalone `INT64` operands, then another run,
-- is the same as folding the concatenated run (`add_legacy`/`full_merge`
-- consume operands in commit order).
theorem counter_foldl_append (b : CounterBits) (xs ys : List CounterBits) :
    (xs ++ ys).foldl counterAdd b = ys.foldl counterAdd (xs.foldl counterAdd b) := by
  -- List.foldl_append splits the fold at the concatenation boundary.
  simp [List.foldl_append]

-- Promise: folding one more operand after a run adds it to the accumulator
-- (`full_merge`'s per-operand loop).
theorem counter_foldl_cons (b x : CounterBits) (xs : List CounterBits) :
    (x :: xs).foldl counterAdd b = xs.foldl counterAdd (counterAdd b x) := by
  -- the head folds into the accumulator before the tail
  rfl

end DiskAnnUntrainedLive
