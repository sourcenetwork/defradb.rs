/-!
# SealedBlobRange — a range of an encrypted large value is a range of its blocks

The story, in plain words. An encrypted value too large to sit in its document is cut into
blocks of at most 65508 plain bytes: every block but the last is full. Each block
is sealed on its own, so what the node stores for it is 28 bytes more than the
plain bytes: a 12-byte nonce in front, the block's bytes hidden under a keystream,
and a 16-byte tag behind. The block's number is sealed in with it, so a block
moved to another place does not open. Blocks follow each other with nothing
between, so a full stored block is 64 KiB, and the stored value is one byte string
a reader can address by position.

Who acts: the writer, which seals each block under its number (`seal_blocks` in
`crates/engine/storage/src/stores/sealed_range.rs`, called by `seal_and_cut`), and the
reader, which asks for `len` plain bytes from plain `offset` (`read_sealed` in
`crates/engine/storage/src/stores/sealed_range.rs`). The reader opens every block
the range touches, checking each against its number and its tag, joins them, and
answers the asked bytes.

What must never happen:

* a range answering bytes other than the value's own bytes at that place;
* a byte of a block's nonce or tag answered as if it were the value's;
* the stored length telling anything of the value but its plain length;
* a stored value too short to hold a block's nonce and a tag being read as a value;
* a range that starts at the value's end or later being answered, an empty value
  asked for bytes among them;
* a changed block changing a block of the value it did not touch;
* a value that arrives in parts being stored as other bytes than the same value sealed
  whole.

Rust anchors: `crates/engine/storage/src/stores/sealed_range.rs` `read_sealed`,
`seal_blocks`, `BlockSealer`, `BLOCK`, `OVERHEAD`;
`crates/database/db/src/write/blob_cut.rs` `seal_and_cut`.

Correspondence note: AES itself is not modeled. Sealing and opening are any pair of
functions that grow a block by 28 bytes and undo each other. Here a block's seal
depends only on its number and its bytes, as if the nonce for each block were fixed.
The crate draws a new random nonce for every block it seals, so sealing a value again
changes every stored block. What a reader gets back is the same for any nonces, so
the theorems about ranges and lengths hold for the crate too. The one about a changed
block leaving the others alone holds only while the nonces stay the same. That the
crate's cipher is AES-GCM is pinned by the Rust tests that seal with it and open
whole values and ranges with it.

Correspondence note: the number of a block is the cipher's own business here; that a
moved block does not open is the last theorem's plain case. That the crate seals the
number in is pinned by the Rust test that moves a stored block and sees the read fail.
-/

namespace SealedBlobRange

/-! ## 1. Blocks and what is stored -/

/-- One byte. -/
abbrev Byte := BitVec 8

/-- What sealing one block adds to its plain bytes: the nonce and the tag. -/
def OVERHEAD : Nat := 28

/-- The plain bytes one block holds: the crate's block size. -/
def PLAIN : Nat := 65508

/-- How many blocks a value of `size` plain bytes is cut into, one for an empty
    value too, so `count B 0 = 1`. -/
def count (B size : Nat) : Nat := max 1 ((size + B - 1) / B)

/-- Block `i` of the value: `B` plain bytes from plain byte `i * B`, the last
    block shorter or empty. -/
def block (B : Nat) (v : List Byte) (i : Nat) : List Byte := (v.drop (i * B)).take B

/-- A cipher: seals one block under its number, opens it back when the number
    matches the one sealed in, and never changes its length but by the overhead.
    It has no law that a block sealed under one number stays shut under another;
    that rests on the crate's tests. -/
structure Cipher where
  /-- Seal one block of plain bytes under its block number. -/
  «seal» : Nat → List Byte → List Byte
  /-- Open one stored block if its number is the one sealed in; none if not. -/
  opens : Nat → List Byte → Option (List Byte)
  /-- A sealed block is 28 bytes longer than its plain bytes. -/
  grows : ∀ i b, («seal» i b).length = b.length + OVERHEAD
  /-- A block sealed under its number opens back to the same bytes. -/
  back : ∀ i b, opens i («seal» i b) = some b

/-- The stored bytes of a value: every block sealed under its number, in order,
    with nothing between. The crate's `seal_and_cut`. -/
def stored (C : Cipher) (B : Nat) (v : List Byte) : List Byte :=
  (List.range (count B v.length)).flatMap fun i => C.«seal» i (block B v i)

/-- The stored bytes of block `i`: a full stored block is `B + 28` bytes, and a
    block starts at `i * (B + 28)` stored bytes. -/
def storedBlock (B : Nat) (s : List Byte) (i : Nat) : List Byte :=
  (s.drop (i * (B + OVERHEAD))).take (B + OVERHEAD)

/-! ## 2. What a stored length says and what a range answers -/

/-- The plain length a stored length tells: none when the stored bytes cannot hold
    a block's nonce and tag, or when an empty last block follows another, else the
    plain length. -/
def plainLen (B storedLen : Nat) : Option Nat :=
  -- Shorter than a block's overhead is no sealed value.
  if storedLen < OVERHEAD then none
  else
    -- Each stored block is at most `B + 28` bytes, so this many blocks were sealed.
    let blocks := (storedLen + (B + OVERHEAD) - 1) / (B + OVERHEAD)
    -- Every block gave back 28 bytes of overhead.
    let size := storedLen - blocks * OVERHEAD
    -- The blocks must be exactly as many as a value of that length is cut into:
    -- an empty last block after another is not a value anyone stored.
    if count B size = blocks then some size else none

/-- Open stored blocks `i`, `i + 1`, ... for `n` blocks in a row; none as soon as
    one does not open under its own number. -/
def openBlocks (C : Cipher) (B : Nat) (s : List Byte) : Nat → Nat → Option (List (List Byte))
  -- No blocks left to open.
  | 0, _ => some []
  -- Open this block, then the ones after it.
  | n + 1, i =>
    match C.opens i (storedBlock B s i) with
    | none => none
    | some b =>
      match openBlocks C B s n (i + 1) with
      | none => none
      | some bs => some (b :: bs)

/-- `len` plain bytes from plain `offset` of a stored value: none when the stored
    bytes are not a sealed value or the range is past its end, else the bytes the
    blocks the range touches hold there. The crate's `read_sealed`. -/
def readRange (C : Cipher) (B : Nat) (s : List Byte) (offset len : Nat) : Option (List Byte) :=
  match plainLen B s.length with
  -- Not a sealed value at all.
  | none => none
  | some size =>
    -- An empty value asked for nothing answers the empty range.
    if offset = 0 ∧ size = 0 ∧ len = 0 then some []
    -- No byte of the value is there.
    else if size ≤ offset then none
    -- Nothing asked for answers nothing.
    else if len = 0 then some []
    else
      -- Open the blocks from the one holding `offset` to the one holding the last
      -- asked byte, join them, and answer the asked part.
      let first := offset / B
      let last := (min (offset + len) size - 1) / B
      match openBlocks C B s (last + 1 - first) first with
      | none => none
      | some bs => some (((bs.flatten).drop (offset % B)).take len)

/-! ## 3. Blocks lie where the reader looks for them -/

/-- Blocks of `c` bytes each add up: when every one is `c` bytes long, the
    joined list is `n * c` bytes long. -/
theorem flatMap_range_length (n c : Nat) (f : Nat → List Byte)
    (full : ∀ i, i < n → (f i).length = c) :
    ((List.range n).flatMap f).length = n * c := by
  -- One block at a time: adding the last block adds `c` bytes.
  induction n with
  | zero => simp
  | succ n ih =>
    rw [List.range_succ, List.flatMap_append, List.length_append,
      ih (fun i hi => full i (by omega))]
    rw [List.flatMap_singleton, full n (Nat.lt_succ_self n), Nat.succ_mul]

/-- Filling blocks of `c` bytes: when every block but the last is `c` bytes long,
    dropping the blocks before `i` and taking `c` bytes gives block `i`. -/
theorem flatMap_range_get (n c : Nat) (f : Nat → List Byte)
    (full : ∀ i, i + 1 < n → (f i).length = c)
    (last : ∀ i, i < n → (f i).length ≤ c)
    (i : Nat) (hi : i < n) :
    (((List.range n).flatMap f).drop (i * c)).take c = f i := by
  -- Look at the last block in turn: either `i` is before it or it is it.
  induction n with
  | zero => exact absurd hi (Nat.not_lt_zero i)
  | succ n ih =>
    rw [List.range_succ, List.flatMap_append, List.flatMap_cons, List.flatMap_nil,
      List.append_nil]
    by_cases hlt : i < n
    · -- `i` is among the blocks before the last.
      have hfull : ∀ j, j + 1 < n → (f j).length = c := fun j hj => full j (by omega)
      have hlast : ∀ j, j < n → (f j).length ≤ c := fun j hj => last j (by omega)
      have hlen : ((List.range n).flatMap f).length = n * c :=
        flatMap_range_length n c f (fun j hj => full j (by omega))
      -- `i`'s block is untouched by what follows it.
      have hfit : i * c ≤ ((List.range n).flatMap f).length := by
        rw [hlen]
        exact Nat.mul_le_mul_right c (Nat.le_of_lt hlt)
      rw [List.drop_append_of_le_length hfit]
      have hshort : (f i).length = c := full i (by omega)
      have hside : (((List.range n).flatMap f).drop (i * c)).take c = f i :=
        ih hfull hlast hlt
      have hlong : c ≤ (((List.range n).flatMap f).drop (i * c)).length := by
        have := List.length_take c (((List.range n).flatMap f).drop (i * c))
        rw [hside, hshort] at this
        omega
      rw [List.take_append_of_le_length hlong, hside]
    · -- `i` is the last block.
      have heq : i = n := by omega
      rw [heq]
      have hlen : ((List.range n).flatMap f).length = n * c :=
        flatMap_range_length n c f (fun j hj => full j (by omega))
      rw [← hlen]
      have hdrop := List.drop_left (List.flatMap f (List.range n)) (f n)
      rw [hdrop]
      exact List.take_of_length_le (last n (Nat.lt_succ_self n))

/-! ## 4. The stored length tells the plain length and nothing else -/

/-- A full block is exactly 64 KiB. -/
theorem full_block_is_64_kib : PLAIN + OVERHEAD = 65536 := by decide

/-- Sums of joined lists add up. -/
theorem sum_append (a b : List Nat) : (a ++ b).sum = a.sum + b.sum := by
  -- One number at a time.
  induction a with
  | nil => simp
  | cons x xs ih => simp only [List.cons_append, List.sum_cons, ih]; omega

/-- Adding `c` to every one of `n` numbers adds `n * c`. -/
theorem sum_range_add (n c : Nat) (g : Nat → Nat) :
    ((List.range n).map fun i => g i + c).sum = ((List.range n).map g).sum + n * c := by
  -- One number at a time.
  induction n with
  | zero => simp
  | succ n ih =>
    rw [List.range_succ, List.map_append, List.map_append, sum_append, sum_append, ih]
    simp only [List.map_singleton, List.map_cons, List.map_nil, List.sum_cons,
      List.sum_nil, Nat.add_zero, Nat.succ_mul]
    omega

/-- The blocks of `n` add up to the bytes the value has in its first `n` blocks:
    `n * B` of them, or all it has if it is shorter. -/
theorem block_len_sum (B n : Nat) (v : List Byte) :
    ((List.range n).map fun i => (block B v i).length).sum = min (n * B) v.length := by
  -- One block at a time.
  induction n with
  | zero => simp
  | succ n ih =>
    rw [List.range_succ, List.map_append, sum_append, ih, List.map_singleton]
    simp only [List.map_cons, List.map_nil, List.sum_cons, List.sum_nil, Nat.add_zero]
    -- Block `n` holds the bytes from `n * B` on, `B` of them at most.
    have hblen : (block B v n).length = min B (v.length - n * B) := by
      simp only [block, List.length_take, List.length_drop]
    rw [hblen, Nat.succ_mul]
    omega

/-- The blocks a value is cut into cover it: `size ≤ count B size * B` whenever
    `B > 0`. -/
theorem count_times_block (B size : Nat) (Bpos : 0 < B) :
    size ≤ count B size * B := by
  -- The whole blocks and the remainder reach the size.
  have hq := Nat.div_add_mod (size + B - 1) B
  have hr := Nat.mod_lt (size + B - 1) Bpos
  have h1 : size ≤ ((size + B - 1) / B) * B := by
    rw [Nat.mul_comm] at hq
    omega
  -- `count` is at least that many blocks.
  exact Nat.le_trans h1 (Nat.mul_le_mul_right B (Nat.le_max_right 1 _))

/-- A value is stored as its plain bytes plus 28 bytes for every block. -/
theorem stored_length (C : Cipher) (B : Nat) (Bpos : 0 < B) (v : List Byte) :
    (stored C B v).length = v.length + OVERHEAD * count B v.length := by
  unfold stored
  rw [List.length_flatMap]
  -- Every sealed block is 28 bytes longer than its plain bytes.
  have hseal : (List.map (fun i => (C.«seal» i (block B v i)).length)
      (List.range (count B v.length))) =
      List.map (fun i => (block B v i).length + OVERHEAD) (List.range (count B v.length)) := by
    apply List.map_congr_left
    intro i _
    exact C.grows i (block B v i)
  rw [hseal]
  simp only [List.map_map, Function.comp_def]
  rw [sum_range_add, block_len_sum]
  -- The blocks cover the whole value.
  have hcov := count_times_block B v.length Bpos
  rw [Nat.min_eq_right hcov, Nat.mul_comm (count B v.length) OVERHEAD]

/-- The blocks a value is cut into take no more plain bytes than it has, plus a
    block's rounding. -/
theorem count_block_le (B size : Nat) (Bpos : 0 < B) :
    count B size * B ≤ size + B + 27 := by
  -- `count` is the rounded-up quotient, and never less than one.
  unfold count
  by_cases h : 1 ≤ (size + B - 1) / B
  · rw [Nat.max_eq_right h]
    have hq := Nat.div_add_mod (size + B - 1) B
    rw [Nat.mul_comm] at hq
    omega
  · rw [Nat.max_eq_left (by omega)]
    omega

/-- A stored value's length counts the blocks it was sealed in. -/
theorem count_stored_blocks (B size : Nat) (Bpos : 0 < B) :
    (size + OVERHEAD * count B size + (B + OVERHEAD) - 1) / (B + OVERHEAD)
      = count B size := by
  -- The whole blocks cover the size, and one more would overshoot.
  have hcov := count_times_block B size Bpos
  have hnb := count_block_le B size Bpos
  have h1 : count B size * (B + OVERHEAD) = count B size * B + OVERHEAD * count B size := by
    rw [Nat.mul_add, Nat.mul_comm (count B size) OVERHEAD]
  have h2 : (count B size + 1) * (B + OVERHEAD)
      = count B size * B + OVERHEAD * count B size + (B + OVERHEAD) := by
    rw [Nat.succ_mul, h1]
  simp only [OVERHEAD] at hcov hnb h1 h2 ⊢
  apply Nat.div_eq_of_lt_le
  · rw [h1]; omega
  · rw [h2]; omega

/-- The stored length reads back as the plain length. -/
theorem size_from_stored (C : Cipher) (B : Nat) (Bpos : 0 < B) (v : List Byte) :
    plainLen B (stored C B v).length = some v.length := by
  rw [stored_length C B Bpos v]
  obtain ⟨Bpos', hcount⟩ : 0 < B ∧ 1 ≤ count B v.length := ⟨Bpos, Nat.le_max_left 1 _⟩
  -- Every block adds its overhead, so the length is at least one block's.
  have hover : OVERHEAD ≤ OVERHEAD * count B v.length :=
    Nat.mul_le_mul_left OVERHEAD hcount
  have hbig : ¬ (v.length + OVERHEAD * count B v.length < OVERHEAD) := by omega
  have hb := count_stored_blocks B v.length Bpos
  unfold plainLen
  rw [if_neg hbig]
  dsimp only
  rw [hb]
  have hsz : v.length + OVERHEAD * count B v.length - count B v.length * OVERHEAD
      = v.length := by
    rw [Nat.mul_comm (count B v.length) OVERHEAD, Nat.add_sub_cancel]
  rw [hsz, if_pos rfl]

/-- Stored bytes too short to hold a block's nonce and tag are never read as a
    value. -/
theorem too_short_is_refused (C : Cipher) (B : Nat) (s : List Byte) (offset len : Nat)
    (short : s.length < OVERHEAD) :
    readRange C B s offset len = none := by
  -- The stored length tells nothing, so no range is answered.
  simp [readRange, plainLen, short]

/-! ## 5. Reading a range of a stored value -/

/-- A block holds at most its `B` plain bytes. -/
theorem block_length_le (B : Nat) (v : List Byte) (i : Nat) :
    (block B v i).length ≤ B := by
  simp only [block, List.length_take]
  exact Nat.min_le_left _ _

/-- A block before the last is full: `B` plain bytes. -/
theorem block_length_full (B : Nat) (v : List Byte) (i : Nat)
    (h : (i + 1) * B ≤ v.length) :
    (block B v i).length = B := by
  simp only [block, List.length_take, List.length_drop]
  rw [Nat.min_eq_left]
  rw [Nat.succ_mul] at h
  omega

/-- Every block but the last holds `B` plain bytes: block `i` is full whenever
    there is a block after it. -/
theorem block_length_of_lt_count (B : Nat) (v : List Byte) (Bpos : 0 < B)
    (i : Nat) (hi : i + 1 < count B v.length) :
    (block B v i).length = B := by
  apply block_length_full
  -- The block before the last ends before the value does.
  unfold count at hi
  by_cases h1 : (v.length + B - 1) / B ≤ 1
  · rw [Nat.max_eq_left h1] at hi
    omega
  · rw [Nat.max_eq_right (by omega)] at hi
    have hq := Nat.div_add_mod (v.length + B - 1) B
    have hr := Nat.mod_lt (v.length + B - 1) Bpos
    rw [Nat.mul_comm] at hq
    -- `i + 1` is at most one block before the quotient, whose end is before the value's.
    -- Two blocks later is still within the quotient, so this block ends a
    -- block's worth before the quotient's end.
    have hdiv : i + 1 + 1 ≤ (v.length + B - 1) / B := by omega
    have hmul : (i + 1 + 1) * B ≤ v.length + B - 1 := (Nat.le_div_iff_mul_le Bpos).mp hdiv
    rw [Nat.add_mul] at hmul
    omega

/-- The stored block `i` is where the reader looks for it: the seal of plain block
    `i` under its number. -/
theorem block_is_where_it_is_looked_for (C : Cipher) (B : Nat) (Bpos : 0 < B)
    (v : List Byte) (i : Nat) (hi : i < count B v.length) :
    storedBlock B (stored C B v) i = C.«seal» i (block B v i) := by
  unfold storedBlock stored
  -- Every block but the last is `B + 28` bytes long, the last no longer.
  refine flatMap_range_get (count B v.length) (B + OVERHEAD)
    (fun j => C.«seal» j (block B v j)) ?_ ?_ i hi
  · intro j hj
    rw [C.grows, block_length_of_lt_count B v Bpos j hj]
  · intro j _
    rw [C.grows]
    have := block_length_le B v j
    omega

/-- Opening `n` blocks from `i` gives the value's own plain blocks, when they are
    all there and sealed under their own numbers. -/
theorem openBlocks_stored (C : Cipher) (B : Nat) (Bpos : 0 < B) (v : List Byte) :
    ∀ (n i : Nat), i + n ≤ count B v.length →
      openBlocks C B (stored C B v) n i =
        some ((List.range n).map fun k => block B v (i + k)) := by
  -- One block at a time: the first opens under its number, then the rest.
  intro n
  induction n with
  | zero => intro i _; simp [openBlocks]
  | succ n ih =>
    intro i hle
    have hlt : i < count B v.length := by omega
    have hstep : openBlocks C B (stored C B v) (n + 1) i =
        match C.opens i (storedBlock B (stored C B v) i) with
        | none => none
        | some b =>
          match openBlocks C B (stored C B v) n (i + 1) with
          | none => none
          | some bs => some (b :: bs) := rfl
    rw [hstep, block_is_where_it_is_looked_for C B Bpos v i hlt, C.back]
    rw [ih (i + 1) (by omega)]
    simp only []
    -- The first block is `i`, and the rest count from `i + 1`.
    rw [List.range_succ_eq_map, List.map_cons, List.map_map]
    congr 2
    apply List.map_congr_left
    intro k _
    simp only [Function.comp_def, Nat.succ_eq_add_one]
    congr 1
    omega

/-- Joined blocks from `i` on are the value dropped to block `i`. -/
theorem flatten_blocks (B : Nat) (v : List Byte) (i : Nat) :
    ∀ n : Nat, ((List.range n).map fun k => block B v (i + k)).flatten =
      (v.drop (i * B)).take (n * B) := by
  -- One block at a time: each one is the next `B` bytes.
  intro n
  induction n with
  | zero => simp
  | succ n ih =>
    rw [List.range_succ, List.map_append, List.map_singleton, List.flatten_append, ih]
    simp only [List.flatten_singleton, block]
    have hadd : (i + n) * B = i * B + n * B := Nat.add_mul i n B
    rw [hadd, Nat.succ_mul, List.take_add, List.drop_drop, Nat.add_comm (i * B) (n * B)]

/-- A place no later lies in a block no later. -/
theorem same_or_earlier_block (B a b : Nat) (Bpos : 0 < B) (le : a ≤ b) : a / B ≤ b / B :=
  (Nat.le_div_iff_mul_le Bpos).mpr (Nat.le_trans (Nat.div_mul_le_self a B) le)

/-- The promise: a range that starts inside the value answers exactly the value's
    own bytes from there, cut off at the value's end. No byte of a nonce or of a
    tag is among them. -/
theorem range_is_the_plain_range (C : Cipher) (B : Nat) (Bpos : 0 < B)
    (v : List Byte) (offset len : Nat) (inside : offset < v.length) :
    readRange C B (stored C B v) offset len = some ((v.drop offset).take len) := by
  -- The stored length tells the plain length, which `offset` is inside.
  have hplain := size_from_stored C B Bpos v
  have hsize : (stored C B v).length = v.length + OVERHEAD * count B v.length :=
    stored_length C B Bpos v
  unfold readRange
  rw [hplain]
  dsimp only
  have h1 : ¬ (offset = 0 ∧ v.length = 0 ∧ len = 0) := by omega
  have h2 : ¬ (v.length ≤ offset) := by omega
  rw [if_neg h1, if_neg h2]
  by_cases hlen0 : len = 0
  · -- Nothing asked for answers nothing.
    rw [if_pos hlen0]
    simp [hlen0]
  · rw [if_neg hlen0]
    -- The blocks the range touches: from `offset`'s block to the last asked byte's.
    have hmpos : 0 < min (offset + len) v.length := by omega
    have hfirstle : offset / B ≤ (min (offset + len) v.length - 1) / B :=
      same_or_earlier_block B _ _ Bpos (by omega)
    have hcount : (min (offset + len) v.length - 1) / B + 1 ≤ count B v.length := by
      -- The last asked byte is no later than the value's last byte.
      have hstep : (min (offset + len) v.length - 1) / B ≤ (v.length - 1) / B :=
        same_or_earlier_block B _ _ Bpos (by omega)
      -- The value's last byte lies in its last block.
      have hlast : (v.length + B - 1) / B = (v.length - 1) / B + 1 := by
        have hsum : v.length + B - 1 = (v.length - 1) + B := by omega
        rw [hsum, Nat.add_div_right _ Bpos]
      have hmax : (v.length + B - 1) / B ≤ count B v.length := Nat.le_max_right 1 _
      omega
    -- Open exactly those blocks, which are the value's own plain blocks.
    rw [openBlocks_stored C B Bpos v
      ((min (offset + len) v.length - 1) / B + 1 - offset / B) (offset / B) (by omega)]
    simp only []
    -- Joined, they are the value from the first block's start.
    rw [flatten_blocks]
    congr 1
    -- `offset` lies `offset % B` bytes into its block.
    have hoff : offset / B * B + offset % B = offset := by
      rw [Nat.mul_comm]; exact Nat.div_add_mod offset B
    -- The last block opened ends after the last asked byte.
    have hend : min (offset + len) v.length
        ≤ ((min (offset + len) v.length - 1) / B + 1) * B := by
      have hq := Nat.div_add_mod (min (offset + len) v.length - 1) B
      have hr := Nat.mod_lt (min (offset + len) v.length - 1) Bpos
      rw [Nat.mul_comm] at hq
      rw [Nat.add_mul, Nat.one_mul]
      omega
    rw [Nat.mul_sub_right_distrib, List.drop_take, List.drop_drop, List.take_take, hoff,
      List.take_eq_take_iff, List.length_drop]
    omega

/-- A range that starts at the value's end or later is refused, and so is a range of
    an empty value that asks for bytes, so a block's tag is never answered as bytes
    of the value. -/
theorem past_the_end_is_refused (C : Cipher) (B : Nat) (Bpos : 0 < B)
    (v : List Byte) (offset len : Nat)
    (outside : v.length ≤ offset) (asks : 0 < offset ∨ 0 < len) :
    readRange C B (stored C B v) offset len = none := by
  -- The stored length tells the plain length, and `offset` is not inside it.
  unfold readRange
  rw [size_from_stored C B Bpos v]
  dsimp only
  rw [if_neg (by omega), if_pos outside]

/-- An empty value asked for nothing answers the empty range, as a value in the
    clear does. -/
theorem an_empty_value_answers_nothing (C : Cipher) (B : Nat) (Bpos : 0 < B) :
    readRange C B (stored C B []) 0 0 = some [] := by
  -- Its one block holds no bytes, so its plain length is 0.
  simp [readRange, size_from_stored C B Bpos []]

/-- Two values of one length that agree on block `j` store the same bytes there:
    changing another block leaves block `j` alone. The nonces are fixed here: the
    crate draws a new one for every block it seals, so sealing a value again changes
    them all. -/
theorem a_changed_block_leaves_the_others (C : Cipher) (B : Nat) (Bpos : 0 < B)
    (u w : List Byte) (j : Nat)
    (sameLen : u.length = w.length) (agrees : block B u j = block B w j)
    (hj : j < count B u.length) :
    storedBlock B (stored C B u) j = storedBlock B (stored C B w) j := by
  -- Both are the seal of the same plain block under the same number.
  rw [block_is_where_it_is_looked_for C B Bpos u j hj,
    block_is_where_it_is_looked_for C B Bpos w j (sameLen ▸ hj), agrees]

/-! ## 6. What breaks without the block's number -/

/-- A toy cipher that hides nothing: a nonce of zeros in front, the block's bytes
    in the clear, a tag of zeros behind. -/
def toySeal (_i : Nat) (b : List Byte) : List Byte :=
  List.replicate 12 0 ++ b ++ List.replicate 16 0

/-- The toy cipher's `opens`: it never looks at the block number. -/
def toyOpens (_i : Nat) (s : List Byte) : Option (List Byte) :=
  if s.length < OVERHEAD then none else some ((s.drop 12).take (s.length - OVERHEAD))

/-- The toy cipher: grows by 28 bytes and opens what it sealed, but ignores the
    number it is given. -/
def toy : Cipher where
  «seal» := toySeal
  opens := toyOpens
  grows := by
    intro i b
    simp only [toySeal, List.length_append, List.length_replicate, OVERHEAD]
    omega
  back := by
    intro i b
    have hlen : (toySeal i b).length = b.length + OVERHEAD := by
      simp only [toySeal, List.length_append, List.length_replicate, OVERHEAD]
      omega
    have hnot : ¬ ((toySeal i b).length < OVERHEAD) := by omega
    show toyOpens i (toySeal i b) = some b
    unfold toyOpens
    rw [if_neg hnot, hlen, Nat.add_sub_cancel]
    -- The 12 zeros in front are skipped, and the 16 behind are past the take.
    unfold toySeal
    rw [List.append_assoc]
    have hdrop := List.drop_left (List.replicate 12 (0 : Byte)) (b ++ List.replicate 16 0)
    have h12 : (List.replicate 12 (0 : Byte)).length = 12 := by simp
    rw [h12] at hdrop
    rw [hdrop, List.take_left]

/-- A value of two blocks of four plain bytes. -/
def toyValue : List Byte := [1, 2, 3, 4, 5, 6, 7, 8]

/-- The same stored value with its two stored blocks swapped. -/
def toySwapped : List Byte :=
  storedBlock 4 (stored toy 4 toyValue) 1 ++ storedBlock 4 (stored toy 4 toyValue) 0

/-- Without the number sealed in, a reader answers a block moved to another place
    as if it were in place: the swapped value reads as the moved block's bytes. -/
theorem neg_without_the_number :
    readRange toy 4 toySwapped 0 4 = some ((toyValue.drop 4).take 4) ∧
    readRange toy 4 (stored toy 4 toyValue) 0 4 = some ((toyValue.drop 0).take 4) := by
  decide

/-! ## 7. A value that arrives in parts -/

/-- What the writer holds between two parts: how many blocks it sealed, the bytes of
    the block it has not filled yet, and the stored bytes it gave out. The crate's
    `BlockSealer`. -/
structure Sealer where
  /-- The number the next block is sealed under. -/
  number : Nat
  /-- The plain bytes waiting for their block to fill. -/
  text : List Byte
  /-- The stored bytes given out so far. -/
  out : List Byte

/-- A writer that got nothing yet. -/
def start : Sealer := ⟨0, [], []⟩

/-- One more byte: it joins the waiting ones, and a block that is full is sealed under
    its number at once. -/
def pushByte (C : Cipher) (B : Nat) (s : Sealer) (b : Byte) : Sealer :=
  if (s.text ++ [b]).length = B then
    -- The block is full: seal it and start the next one empty.
    ⟨s.number + 1, [], s.out ++ C.«seal» s.number (s.text ++ [b])⟩
  else
    -- There is still room: only wait.
    ⟨s.number, s.text ++ [b], s.out⟩

/-- One more part is its bytes, one after another. The crate's `BlockSealer::push`. -/
def push (C : Cipher) (B : Nat) (s : Sealer) (part : List Byte) : Sealer :=
  part.foldl (pushByte C B) s

/-- The end of the value: the waiting bytes are the last block, and a value of no bytes
    still has one. The crate's `BlockSealer::finish`. -/
def finish (C : Cipher) (s : Sealer) : List Byte :=
  if s.number = 0 ∨ s.text ≠ [] then s.out ++ C.«seal» s.number s.text else s.out

/-- What is true after the bytes `v`, however they came: every full block was given out
    sealed under its number, and what waits is the rest of `v`, less than a block. -/
structure After (C : Cipher) (B : Nat) (v : List Byte) (s : Sealer) : Prop where
  /-- The sealed blocks lie inside the value. -/
  within : s.number * B ≤ v.length
  /-- What waits is everything after them. -/
  waits : s.text = v.drop (s.number * B)
  /-- What waits is less than a block. -/
  short : s.text.length < B
  /-- What was given out is those blocks, each sealed under its number. -/
  gave : s.out = (List.range s.number).flatMap fun i => C.«seal» i (block B v i)

/-- One more byte at the end of a value leaves its full blocks as they were. -/
theorem full_block_stays (B : Nat) (v : List Byte) (b : Byte) (i : Nat)
    (full : (i + 1) * B ≤ v.length) : block B (v ++ [b]) i = block B v i := by
  have hstep : (i + 1) * B = i * B + B := Nat.succ_mul i B
  unfold block
  -- The block starts inside `v`, so dropping leaves the new byte at the end.
  rw [List.drop_append_of_le_length (by omega)]
  -- And it ends inside `v`, so taking never reaches the new byte.
  rw [List.take_append_of_le_length (by rw [List.length_drop]; omega)]

/-- One more byte keeps [`After`] true. -/
theorem push_byte_after (C : Cipher) (B : Nat) (v : List Byte) (s : Sealer) (b : Byte)
    (h : After C B v s) : After C B (v ++ [b]) (pushByte C B s b) := by
  obtain ⟨within, waits, short, gave⟩ := h
  -- The waiting bytes and the new one are the rest of the longer value.
  have hrest : s.text ++ [b] = (v ++ [b]).drop (s.number * B) := by
    rw [List.drop_append_of_le_length within, waits]
  have hlen : s.text.length = v.length - s.number * B := by
    rw [waits, List.length_drop]
  -- The blocks given out so far are blocks of the longer value too.
  have hgave : (List.range s.number).flatMap (fun i => C.«seal» i (block B (v ++ [b]) i)) =
      s.out := by
    rw [gave]
    simp only [List.flatMap]
    congr 1
    apply List.map_congr_left
    intro i hi
    have hlt : i < s.number := List.mem_range.mp hi
    have hle : (i + 1) * B ≤ s.number * B := Nat.mul_le_mul_right B hlt
    rw [full_block_stays B v b i (by omega)]
  unfold pushByte
  split
  · -- The byte filled the block.
    rename_i hfull
    have hlast : (s.text ++ [b]).length = s.text.length + 1 := by simp
    have hstep : (s.number + 1) * B = s.number * B + B := Nat.succ_mul s.number B
    refine ⟨?_, ?_, ?_, ?_⟩
    · simp only [List.length_append, List.length_singleton]; omega
    · -- Nothing is left after the block.
      symm
      apply List.drop_eq_nil_of_le
      simp only [List.length_append, List.length_singleton]; omega
    · simp only [List.length_nil]; omega
    · simp only []
      rw [List.range_succ, List.flatMap_append, hgave]
      -- The new last block is the whole rest.
      have hblock : block B (v ++ [b]) s.number = s.text ++ [b] := by
        unfold block
        rw [← hrest, ← hfull, List.take_length]
      simp [List.flatMap, hblock]
  · -- There is still room in the block.
    rename_i hroom
    have hlast : (s.text ++ [b]).length = s.text.length + 1 := by simp
    refine ⟨?_, hrest, ?_, hgave.symm⟩
    · simp only [List.length_append, List.length_singleton]; omega
    · simp only [] at *; omega

/-- [`After`] holds once any bytes went in, one after another. -/
theorem pushed_after (C : Cipher) (B : Nat) :
    ∀ (more v : List Byte) (s : Sealer), After C B v s →
      After C B (v ++ more) (push C B s more) := by
  intro more
  induction more with
  | nil => intro v s h; simpa [push] using h
  | cons b more ih =>
    intro v s h
    have hnext := ih (v ++ [b]) (pushByte C B s b) (push_byte_after C B v s b h)
    simpa [push, List.append_assoc] using hnext

/-- A value that arrives in parts is stored as the same bytes as one sealed whole, however
    it is split: `push` for each part and `finish` at the end give `stored`. -/
theorem parts_are_stored_as_the_whole (C : Cipher) (B : Nat) (Bpos : 0 < B)
    (parts : List (List Byte)) :
    finish C (parts.foldl (push C B) start) = stored C B parts.flatten := by
  -- Going part by part is going byte by byte through all of them.
  have hflat : ∀ (parts : List (List Byte)) (s : Sealer),
      parts.foldl (push C B) s = push C B s parts.flatten := by
    intro parts
    induction parts with
    | nil => intro s; rfl
    | cons part parts ih =>
      intro s
      rw [List.foldl_cons, ih, List.flatten_cons]
      simp only [push, List.foldl_append]
  rw [hflat]
  generalize parts.flatten = v
  -- A writer that got nothing is the empty value's.
  have hstart : After C B [] start := ⟨by simp [start], by simp [start], by simpa [start] using Bpos, by simp [start]⟩
  have h := pushed_after C B v [] start hstart
  rw [List.nil_append] at h
  generalize push C B start v = s at h
  obtain ⟨within, waits, short, gave⟩ := h
  have hlen : s.text.length = v.length - s.number * B := by
    rw [waits, List.length_drop]
  -- What waits is the block after the sealed ones.
  have hrest : block B v s.number = s.text := by
    unfold block
    rw [← waits]
    exact List.take_of_length_le (by omega)
  unfold finish stored
  split
  · -- A last block is sealed, so the value has one block more.
    rename_i hlast
    have hcount : count B v.length = s.number + 1 := by
      unfold count
      cases hlast with
      | inl zero =>
        rw [zero, Nat.zero_mul] at hlen
        have hle : (v.length + B - 1) / B < 2 := by
          apply (Nat.div_lt_iff_lt_mul Bpos).mpr
          omega
        rw [zero]; omega
      | inr waiting =>
        have hpos : 0 < s.text.length := List.length_pos_iff.mpr waiting
        have hdiv : (v.length + B - 1) / B = s.number + 1 := by
          have hsum : v.length + B - 1 = (s.text.length - 1) + (s.number + 1) * B := by
            rw [Nat.succ_mul]; omega
          rw [hsum, Nat.add_mul_div_right _ _ Bpos, Nat.div_eq_of_lt (by omega), Nat.zero_add]
        rw [hdiv]; omega
    rw [hcount, List.range_succ, List.flatMap_append, ← gave]
    simp [List.flatMap, hrest]
  · -- The value ended with a full block, which is stored already.
    rename_i hnone
    have hnum : s.number ≠ 0 := fun zero => hnone (Or.inl zero)
    have hempty : s.text = [] := Classical.byContradiction fun some => hnone (Or.inr some)
    have hexact : v.length = s.number * B := by
      rw [hempty, List.length_nil] at hlen; omega
    have hcount : count B v.length = s.number := by
      unfold count
      have hdiv : (v.length + B - 1) / B = s.number := by
        have hsum : v.length + B - 1 = (B - 1) + s.number * B := by omega
        rw [hsum, Nat.add_mul_div_right _ _ Bpos, Nat.div_eq_of_lt (by omega), Nat.zero_add]
      rw [hdiv]; omega
    rw [hcount, ← gave]

end SealedBlobRange

#print axioms SealedBlobRange.full_block_is_64_kib
#print axioms SealedBlobRange.stored_length
#print axioms SealedBlobRange.size_from_stored
#print axioms SealedBlobRange.too_short_is_refused
#print axioms SealedBlobRange.block_is_where_it_is_looked_for
#print axioms SealedBlobRange.range_is_the_plain_range
#print axioms SealedBlobRange.past_the_end_is_refused
#print axioms SealedBlobRange.an_empty_value_answers_nothing
#print axioms SealedBlobRange.a_changed_block_leaves_the_others
#print axioms SealedBlobRange.neg_without_the_number
#print axioms SealedBlobRange.parts_are_stored_as_the_whole

-- A range across two blocks of the toy cipher reads the value's own bytes.
#eval SealedBlobRange.readRange SealedBlobRange.toy 4
  (SealedBlobRange.stored SealedBlobRange.toy 4 SealedBlobRange.toyValue) 3 3 =
  some [4, 5, 6]
