/-!
# SealedBlobRange — a range of an encrypted large value is the range of its
# plain bytes

The story, in plain words. A large value in an encrypted field is sealed before
it is cut into pieces. What the node stores is three parts in a row: a nonce of
12 bytes, the value's bytes each hidden under one byte of a keystream, and a tag
of 16 bytes. The keystream comes in blocks of 16 bytes, and a counter numbers
the blocks. AES-GCM spends counter 1 on the tag, so the value's first block uses
counter 2.

A reader may ask for a few bytes from the middle. The node does not open the
whole value for that. It finds the stored bytes by a shift of 12, computes the
keystream from that position, and takes it off again.

Who acts: the writer, which seals a value (`encrypt_aes`, through
`seal_and_cut`); the reader, which asks for `len` plain bytes from plain
`offset` (`read_sealed`), and has the keystream taken off by `decrypt_aes_range`.

What must never happen:

* a range answering bytes other than the value's own bytes at that place;
* a range answering a byte of the nonce or of the tag as if it were the value's;
* two blocks of one value hidden under one counter, or a block of the value
  under the counter the tag uses;
* stored bytes too short to hold a nonce and a tag being read as a value.

Rust anchors: `crates/engine/storage/src/stores/sealed_range.rs` `read_sealed`,
`OVERHEAD`; `crates/foundation/crypto/src/encryption/aes.rs` `encrypt_aes`,
`decrypt_aes_range`; `crates/database/db/src/write/blob_cut.rs` `seal_and_cut`.

Correspondence note: AES itself is not modeled. The keystream is any function
from a counter and a place in the block to a byte, so every theorem holds
whatever AES answers. That the crate's keystream is the one AES-GCM uses is
pinned by the Rust test that seals with one call and opens ranges with the other.

Correspondence note: the tag is any 16 bytes here. The code checks it on a whole
read and cannot check it on a range; a range trusts the pieces, which were
checked against their hashes when they were stored. So the model says what a
range answers for the bytes that were stored, not what happens to forged ones.

Correspondence note: the code opens a read of the whole value with one call that
also checks the tag. The model reads it as the range from 0, which answers the
same bytes when the tag is right.
-/

namespace SealedBlobRange

/-! ## 1. What is stored -/

/-- One byte. -/
abbrev Byte := BitVec 8

/-- The nonce's length. The crate's `crates/foundation/crypto/src/types.rs` `AES_NONCE_SIZE`. -/
def NONCE : Nat := 12

/-- The tag's length in bytes. -/
def TAG : Nat := 16

/-- What a sealed value grows by. The crate's
    `crates/engine/storage/src/stores/sealed_range.rs` `OVERHEAD`. -/
def OVERHEAD : Nat := 28

/-- The bytes one counter hides. -/
def BLOCK : Nat := 16

/-- The counter is 32 bits wide, so it has this many values. -/
def COUNTERS : Nat := 2 ^ 32

/-- The counter the tag is hidden under. -/
def TAG_COUNTER : Nat := 1

/-- The counter of the value's first block: `start[15] = 2` in `decrypt_aes_range`. -/
def FIRST_COUNTER : Nat := 2

/-- A keystream: the byte for a counter and a place in its block. -/
abbrev Keystream := Nat → Nat → Byte

/-- The counter that hides plain byte `p`. It wraps as a 32-bit number does. -/
def counterOf (p : Nat) : Nat := (FIRST_COUNTER + p / BLOCK) % COUNTERS

/-- The keystream byte that hides plain byte `p`. -/
def pad (ks : Keystream) (p : Nat) : Byte := ks (counterOf p) (p % BLOCK)

/-- Puts the keystream on `bytes`, the first of which is plain byte `p`. Doing
    it a second time takes it off again, so sealing and opening share it. -/
def mask (ks : Keystream) : Nat → List Byte → List Byte
  -- Nothing left to hide.
  | _, [] => []
  -- Hide this byte, and go on with the next place.
  | p, b :: rest => (b ^^^ pad ks p) :: mask ks (p + 1) rest

/-- The stored bytes: nonce, hidden value, tag. The crate's `encrypt_aes`. -/
def sealValue (ks : Keystream) (nonce tag plain : List Byte) : List Byte :=
  nonce ++ (mask ks 0 plain ++ tag)

/-! ## 2. What a read answers -/

/-- What `read_sealed` answers. -/
inductive Answer where
  /-- The plain bytes asked for. -/
  | bytes (value : List Byte)
  /-- The range starts at or past the value's end: `RangeError::PastEnd`. -/
  | pastEnd
  /-- The stored bytes cannot hold a nonce and a tag: `PieceError::SealedLength`. -/
  | tooShort
  deriving DecidableEq

/-- `len` plain bytes from plain `offset`: `read_sealed`, step by step. -/
def readSealed (ks : Keystream) (stored : List Byte) (offset len : Nat) : Answer :=
  -- Shorter than a nonce and a tag is no sealed value.
  if stored.length < OVERHEAD then .tooShort
  -- An empty value answers the empty range at its start.
  else if stored.length - OVERHEAD = 0 ∧ offset = 0 ∧ len = 0 then .bytes []
  -- No byte of the value is there.
  else if stored.length - OVERHEAD ≤ offset then .pastEnd
  -- Shift past the nonce, stop at the value's end, take the keystream off.
  else .bytes (mask ks offset
    ((stored.drop (offset + NONCE)).take (min len (stored.length - OVERHEAD - offset))))

/-! ## 3. The keystream -/

/-- Hiding bytes never changes how many there are. -/
theorem mask_length (ks : Keystream) (p : Nat) (bytes : List Byte) :
    (mask ks p bytes).length = bytes.length := by
  -- One byte out for each byte in, whatever the place.
  induction bytes generalizing p with
  | nil => rfl
  | cons b rest ih => simp [mask, ih]

/-- Hiding twice at one place gives the bytes back. -/
theorem mask_mask (ks : Keystream) (p : Nat) (bytes : List Byte) :
    mask ks p (mask ks p bytes) = bytes := by
  -- Each byte meets the same keystream byte twice, and the two cancel.
  induction bytes generalizing p with
  | nil => rfl
  | cons b rest ih => simp [mask, ih, BitVec.xor_assoc]

/-- Skipping `n` hidden bytes is hiding what is left, `n` places further on. -/
theorem mask_drop (ks : Keystream) (p n : Nat) (bytes : List Byte) :
    (mask ks p bytes).drop n = mask ks (p + n) (bytes.drop n) := by
  -- Skip one byte at a time; each moves the place by one.
  induction n generalizing p bytes with
  | zero => simp
  | succ n ih =>
    cases bytes with
    | nil => simp [mask]
    | cons b rest =>
      simp only [mask, List.drop_succ_cons, ih]
      -- `p + 1 + n` and `p + (n + 1)` are one place.
      rw [Nat.add_right_comm, Nat.add_assoc]

/-- Keeping the first `n` hidden bytes is hiding the first `n` bytes. -/
theorem mask_take (ks : Keystream) (p n : Nat) (bytes : List Byte) :
    (mask ks p bytes).take n = mask ks p (bytes.take n) := by
  -- Keep one byte at a time.
  induction n generalizing p bytes with
  | zero => simp [mask]
  | succ n ih =>
    cases bytes with
    | nil => simp [mask]
    | cons b rest => simp [mask, ih]

/-! ## 4. The layout -/

/-- The overhead is exactly the nonce and the tag. -/
theorem overhead_is_nonce_and_tag : OVERHEAD = NONCE + TAG := rfl

/-- A sealed value is 28 bytes longer than the value, so its stored length tells
    the plain size and nothing else. -/
theorem sealed_length (ks : Keystream) (nonce tag plain : List Byte)
    (hn : nonce.length = NONCE) (ht : tag.length = TAG) :
    (sealValue ks nonce tag plain).length = plain.length + OVERHEAD := by
  -- Add up the three parts.
  simp [sealValue, mask_length, hn, ht, NONCE, TAG, OVERHEAD]
  omega

/-- Past the nonce, the stored bytes are the hidden value and then the tag. -/
theorem drop_nonce (ks : Keystream) (nonce tag plain : List Byte) (offset : Nat)
    (hn : nonce.length = NONCE) :
    (sealValue ks nonce tag plain).drop (offset + NONCE) =
      (mask ks 0 plain ++ tag).drop offset := by
  -- The first 12 bytes skipped are the whole nonce.
  unfold sealValue
  rw [Nat.add_comm, ← hn, ← List.drop_drop, List.drop_left]

/-! ## 5. A range is the value's own range -/

/-- The promise: a range that starts inside the value answers exactly the
    value's bytes from there, cut off at the value's end. No byte of the nonce
    or the tag is among them. -/
theorem range_is_the_plain_range (ks : Keystream) (nonce tag plain : List Byte)
    (offset len : Nat) (hn : nonce.length = NONCE) (ht : tag.length = TAG)
    (inside : offset < plain.length) :
    readSealed ks (sealValue ks nonce tag plain) offset len =
      .bytes ((plain.drop offset).take len) := by
  -- The stored length is the plain length and 28.
  have hlen := sealed_length ks nonce tag plain hn ht
  -- So none of the three early answers applies.
  have h1 : ¬ (plain.length + OVERHEAD < OVERHEAD) := by omega
  have h2 : ¬ (plain.length = 0 ∧ offset = 0 ∧ len = 0) := by omega
  have h3 : ¬ (plain.length ≤ offset) := by omega
  unfold readSealed
  rw [hlen, Nat.add_sub_cancel, if_neg h1, if_neg h2, if_neg h3]
  -- What is taken ends before the tag begins.
  have hfit : min len (plain.length - offset) ≤ ((mask ks 0 plain).drop offset).length := by
    simp only [List.length_drop, mask_length]
    omega
  have hin : offset ≤ (mask ks 0 plain).length := by
    rw [mask_length]
    omega
  rw [drop_nonce ks nonce tag plain offset hn, List.drop_append_of_le_length hin,
    List.take_append_of_le_length hfit, mask_drop, mask_take, Nat.zero_add, mask_mask]
  -- Stopping at the value's end is what `take` does by itself.
  congr 1
  rw [← List.length_drop, List.take_eq_take_iff]
  omega

/-- The whole value read as one range is the whole value. -/
theorem whole_range_is_the_value (ks : Keystream) (nonce tag plain : List Byte)
    (hn : nonce.length = NONCE) (ht : tag.length = TAG) (some_bytes : 0 < plain.length) :
    readSealed ks (sealValue ks nonce tag plain) 0 plain.length = .bytes plain := by
  -- It is the range from 0 of the value's own length.
  rw [range_is_the_plain_range ks nonce tag plain 0 plain.length hn ht some_bytes]
  simp

/-- A range that starts at the value's end or later is refused, so the tag is
    never answered as bytes of the value. -/
theorem past_the_end_is_refused (ks : Keystream) (nonce tag plain : List Byte)
    (offset len : Nat) (hn : nonce.length = NONCE) (ht : tag.length = TAG)
    (outside : plain.length ≤ offset) (asks : 0 < offset ∨ 0 < len) :
    readSealed ks (sealValue ks nonce tag plain) offset len = .pastEnd := by
  have hlen := sealed_length ks nonce tag plain hn ht
  -- It is long enough, and it is not the empty range of an empty value.
  have h1 : ¬ (plain.length + OVERHEAD < OVERHEAD) := by omega
  have h2 : ¬ (plain.length = 0 ∧ offset = 0 ∧ len = 0) := by omega
  unfold readSealed
  rw [hlen, Nat.add_sub_cancel, if_neg h1, if_neg h2, if_pos outside]

/-- An empty value answers its empty range, as a value in the clear does. -/
theorem an_empty_value_answers_nothing (ks : Keystream) (nonce tag : List Byte)
    (hn : nonce.length = NONCE) (ht : tag.length = TAG) :
    readSealed ks (sealValue ks nonce tag []) 0 0 = .bytes [] := by
  have hlen := sealed_length ks nonce tag [] hn ht
  unfold readSealed
  rw [hlen]
  simp

/-- Stored bytes too short for a nonce and a tag are never read as a value. -/
theorem too_short_is_refused (ks : Keystream) (stored : List Byte) (offset len : Nat)
    (short : stored.length < OVERHEAD) :
    readSealed ks stored offset len = .tooShort := by
  -- The first check catches them.
  simp [readSealed, short]

/-! ## 6. No counter is used twice -/

/-- The most plain bytes one nonce may hide: AES-GCM's own limit, 2^32 - 2
    blocks. -/
def MAX_PLAIN : Nat := (COUNTERS - 2) * BLOCK

/-- No block of the value is hidden under the tag's counter. -/
theorem never_the_tag_counter (p : Nat) (fits : p < MAX_PLAIN) :
    counterOf p ≠ TAG_COUNTER := by
  -- Below the limit the counter has not wrapped, so it is at least 2.
  simp only [counterOf, MAX_PLAIN, COUNTERS, BLOCK, FIRST_COUNTER, TAG_COUNTER] at *
  omega

/-- Two bytes of one value share a counter only when they share a block, so no
    keystream byte hides two of them. -/
theorem one_counter_one_block (p q : Nat) (hp : p < MAX_PLAIN) (hq : q < MAX_PLAIN)
    (same : counterOf p = counterOf q) : p / BLOCK = q / BLOCK := by
  -- Without a wrap, equal counters are equal block numbers.
  simp only [counterOf, MAX_PLAIN, COUNTERS, BLOCK, FIRST_COUNTER] at *
  omega

/-! ## 7. What breaks without the rules -/

/-- A keystream that answers its counter, to run the examples on. -/
def counting : Keystream := fun counter place => BitVec.ofNat 8 (counter * 16 + place)

/-- A read that forgets the 12-byte shift, as a buggy node would. -/
def readWithoutShift (ks : Keystream) (stored : List Byte) (offset len : Nat) : List Byte :=
  mask ks offset ((stored.drop offset).take len)

/-- Without the shift a reader gets the nonce back as if it were the value. -/
theorem neg_without_the_shift :
    readWithoutShift counting
      (sealValue counting (List.replicate 12 0) (List.replicate 16 0) [1, 2, 3]) 0 3 ≠ [1, 2, 3] := by
  decide

/-- The keystream started one counter early, at the tag's, as a buggy node would. -/
def maskFromTagCounter (ks : Keystream) (bytes : List Byte) : List Byte :=
  mask (fun counter place => ks (counter - 1) place) 0 bytes

/-- Starting the counter at 1 instead of 2 does not give the value back. -/
theorem neg_from_the_tag_counter :
    maskFromTagCounter counting (mask counting 0 [1, 2, 3]) ≠ [1, 2, 3] := by
  decide

end SealedBlobRange

#print axioms SealedBlobRange.overhead_is_nonce_and_tag
#print axioms SealedBlobRange.sealed_length
#print axioms SealedBlobRange.range_is_the_plain_range
#print axioms SealedBlobRange.whole_range_is_the_value
#print axioms SealedBlobRange.past_the_end_is_refused
#print axioms SealedBlobRange.an_empty_value_answers_nothing
#print axioms SealedBlobRange.too_short_is_refused
#print axioms SealedBlobRange.never_the_tag_counter
#print axioms SealedBlobRange.one_counter_one_block
#print axioms SealedBlobRange.neg_without_the_shift
#print axioms SealedBlobRange.neg_from_the_tag_counter

-- A range across the end of the first block reads the value's own bytes.
#eval SealedBlobRange.readSealed SealedBlobRange.counting
  (SealedBlobRange.sealValue SealedBlobRange.counting (List.replicate 12 0) (List.replicate 16 0)
    ((List.range 40).map (BitVec.ofNat 8))) 14 4 =
  SealedBlobRange.Answer.bytes [14, 15, 16, 17]
