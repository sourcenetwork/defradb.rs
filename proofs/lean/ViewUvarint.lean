import ViewBytes

/-
# ViewUvarint: the ordered number every view key writes its short IDs and output index in

The story, in plain words. A view key holds numbers: a collection's short ID, a
generation's short ID, a document's short ID, an output index. Each is written in the
ordered unsigned varint of the store's keys. A small number (below 240) is one byte: the
number itself. So the number 47 is written as the separator byte `/`, and 118 as `v`.
A middling number (240 to 2287) is two bytes, the first from 0xF0 to 0xF7. A larger
number is a marker byte 0xF7 + n followed by its n big-endian bytes, and those bytes can
be anything, the separator included.

What must hold: the reader gives back every number the writer wrote, and leaves exactly
the bytes after it. A key is therefore split at a number by the number's own length, never
by looking for the next separator. And a number's first byte is either the number itself,
below 240, or at least 240: the facts the key families' disjointness rests on.

Rust this stands for (`crates/engine/storage/src/keys/utils/mod.rs`):
- `encode_uvarint_ascending`: `uvar` here.
- `read_uvarint`, `uvarint_len`: `readUvar` here.
- `crates/engine/storage/src/keys/view/read.rs` `uvarint`: `readUvarStrict` here, the reader of
  the view keys' `parse`, which takes a number only as the writer writes it.
- `crates/engine/storage/src/keys/doc_id_index.rs` `doc_short_id_len`: `readDocShortId` here,
  a uvarint that is never zero.
-/
namespace ViewUvarint

open ViewBytes

-- `be w v`: the low `w` bytes of `v`, most significant first.
def be : Nat → Nat → Bytes
  -- No bytes asked for: nothing.
  | 0, _ => []
  -- The higher bytes first, then the lowest byte.
  | w + 1, v => be w (v / 256) ++ [v % 256]

-- Read big-endian bytes back into a number.
def unbe (bs : Bytes) : Nat := bs.foldl (fun acc b => acc * 256 + b) 0

-- Reading one more byte at the end shifts the number up by a byte and adds it.
theorem unbe_snoc (bs : Bytes) (b : Nat) : unbe (bs ++ [b]) = unbe bs * 256 + b := by
  -- The fold over a row with one more byte takes one more step.
  simp [unbe, List.foldl_append]

-- `be w v` is `w` bytes long.
theorem be_length : ∀ (w v : Nat), (be w v).length = w
  -- No bytes.
  | 0, _ => rfl
  -- The higher bytes and one more.
  | w + 1, v => by simp [be, be_length w (v / 256)]

-- Writing a number that fits in `w` bytes, then reading it, gives the number back.
theorem unbe_be : ∀ (w v : Nat), v < 256 ^ w → unbe (be w v) = v
  -- No bytes: only zero fits, and zero is read.
  | 0, v, h => by
    -- `256 ^ 0` is one, so `v` is zero.
    have hv : v = 0 := by rw [Nat.pow_zero] at h; omega
    -- Reading nothing gives zero.
    subst hv
    -- Nothing was written, and nothing reads as zero.
    rfl
  -- One more byte.
  | w + 1, v, h => by
    -- The number without its lowest byte fits in `w` bytes.
    have hq : v / 256 < 256 ^ w := by
      -- `256 ^ (w + 1)` is `256 ^ w` times 256.
      rw [Nat.pow_succ] at h
      -- Dividing by 256 keeps it below `256 ^ w`.
      omega
    -- Read the higher bytes, then the lowest byte.
    rw [be, unbe_snoc, unbe_be w (v / 256) hq]
    -- The higher part times 256 plus the lowest byte is the number.
    omega

-- How many bytes a number needs: one, or one more than its value shifted down a byte.
def width (v : Nat) : Nat :=
  -- Below 256: one byte.
  if h : v < 256 then 1
  -- Otherwise one byte more than the number shifted down a byte.
  else width (v / 256) + 1
termination_by v

-- Every number fits in the bytes `width` says it needs (proved for every `v` below `n`, for any `n`).
theorem lt_pow_width_aux : ∀ (n v : Nat), v < n → v < 256 ^ width v
  -- No number is below zero.
  | 0, v, h => absurd h (Nat.not_lt_zero v)
  -- Numbers below `n + 1`.
  | n + 1, v, h => by
    -- Look at the two cases of `width`.
    unfold width
    -- Split on whether the number is below 256.
    split
    -- Below 256: one byte holds it.
    · rename_i hv
      -- `256 ^ 1` is 256.
      rw [Nat.pow_one]
      -- And the number is below it.
      exact hv
    -- Otherwise: the number shifted down fits, so the number fits in one more byte.
    · rename_i hv
      -- The shifted number fits in its own width.
      have ih := lt_pow_width_aux n (v / 256) (by omega)
      -- One more byte multiplies the room by 256.
      rw [Nat.pow_succ]
      -- So the number fits.
      omega

-- Every number fits in the bytes `width` says it needs.
theorem lt_pow_width (v : Nat) : v < 256 ^ width v :=
  -- Any bound above `v` will do.
  lt_pow_width_aux (v + 1) v (Nat.lt_succ_self v)

-- A number needs at least one byte.
theorem width_pos (v : Nat) : 1 ≤ width v := by
  -- Look at the two cases of `width`.
  unfold width
  -- Both are at least one.
  split <;> omega

-- `encode_uvarint_ascending`: one byte below 240, two bytes up to 2287, else a marker and big-endian bytes.
def uvar (v : Nat) : Bytes :=
  -- Small: the number itself.
  if v < 240 then [v]
  -- Middling: 0xF0 plus the high part, then the low byte, of `v - 240`.
  else if v ≤ 2287 then [240 + (v - 240) / 256, (v - 240) % 256]
  -- Large: 0xF7 plus the width, then the big-endian bytes.
  else (247 + width v) :: be (width v) v

-- `read_uvarint`: the first byte says how many bytes follow.
def readUvar : Bytes → Option (Nat × Bytes)
  -- No bytes: nothing to read.
  | [] => none
  -- Look at the first byte.
  | b :: rest =>
    -- Below 0xF0: it is the number.
    if b < 240 then some (b, rest)
    -- 0xF0 to 0xF7: one more byte, and the number is 240 plus both.
    else if b < 248 then
      match rest with
      -- The second byte is missing.
      | [] => none
      -- The second byte is there.
      | low :: rest' => some (240 + (b - 240) * 256 + low, rest')
    -- 0xF8 and up: `b - 0xF7` big-endian bytes follow, if they are all there.
    else if b - 247 ≤ rest.length then some (unbe (rest.take (b - 247)), rest.drop (b - 247))
    -- Some are missing.
    else none

-- One step of the reader on a row with a first byte, spelled out.
theorem readUvar_cons (b : Nat) (rest : Bytes) :
    readUvar (b :: rest) =
      (if b < 240 then some (b, rest)
      else if b < 248 then
        (match rest with
        | [] => none
        | low :: rest' => some (240 + (b - 240) * 256 + low, rest'))
      else if b - 247 ≤ rest.length then some (unbe (rest.take (b - 247)), rest.drop (b - 247))
      else none) := rfl

-- Reading a written number, with anything after it, gives the number and leaves the rest.
theorem readUvar_append (v : Nat) (rest : Bytes) : readUvar (uvar v ++ rest) = some (v, rest) := by
  -- Small numbers.
  by_cases h1 : v < 240
  -- One byte, read back as it is.
  · unfold uvar
    -- Take the one-byte branch of the writer.
    rw [if_pos h1]
    -- Put the byte in front of the rest.
    simp only [List.cons_append, List.nil_append]
    -- The reader takes its one-byte branch too.
    rw [readUvar_cons, if_pos h1]
  -- Middling numbers.
  · by_cases h2 : v ≤ 2287
    -- Two bytes: the first is from 0xF0 to 0xF7.
    · have e1 : ¬ (240 + (v - 240) / 256 < 240) := by omega
      -- And below 0xF8.
      have e2 : 240 + (v - 240) / 256 < 248 := by omega
      -- Take the two-byte branch of the writer.
      unfold uvar
      -- Skip the one-byte branch and choose the two-byte one.
      rw [if_neg h1, if_pos h2]
      -- Put the two bytes in front of the rest.
      simp only [List.cons_append, List.nil_append]
      -- The reader takes its two-byte branch.
      rw [readUvar_cons, if_neg e1, if_pos e2]
      -- The two bytes give back `v`: plain arithmetic.
      exact congrArg (fun x => some (x, rest)) (by omega)
    -- Large numbers: a marker, then `width v` big-endian bytes.
    · have hw := width_pos v
      -- The marker is not below 0xF0.
      have e1 : ¬ (247 + width v < 240) := by omega
      -- Nor below 0xF8.
      have e2 : ¬ (247 + width v < 248) := by omega
      -- The marker names exactly `width v` bytes.
      have e3 : 247 + width v - 247 = width v := by omega
      -- Those bytes are all there.
      have e4 : width v ≤ (be (width v) v ++ rest).length := by
        -- The row is the bytes and the rest.
        rw [List.length_append, be_length]
        -- So it holds at least the bytes.
        exact Nat.le_add_right _ _
      -- Take the large branch of the writer.
      unfold uvar
      -- Skip the two smaller branches.
      rw [if_neg h1, if_neg h2, List.cons_append]
      -- The reader takes its large branch and reads exactly the written bytes.
      rw [readUvar_cons, if_neg e1, if_neg e2, e3, if_pos e4,
        take_of_length (be_length (width v) v), drop_of_length (be_length (width v) v),
        unbe_be (width v) v (lt_pow_width v)]

-- The reader is a reader for the writer.
theorem uvar_reads : Reads uvar readUvar := readUvar_append

-- A number with nothing after it reads back leaving nothing.
theorem readUvar_self (v : Nat) : readUvar (uvar v) = some (v, []) := by
  -- It is the case of an empty tail.
  simpa using readUvar_append v []

-- The shape of a written number's first byte: the number itself below 240, else at least 240.
theorem uvar_shape (v : Nat) :
    (v < 240 ∧ uvar v = [v]) ∨ (∃ b rest, uvar v = b :: rest ∧ 240 ≤ b) := by
  -- Small numbers.
  by_cases h1 : v < 240
  -- One byte: the number.
  · exact Or.inl ⟨h1, by unfold uvar; rw [if_pos h1]⟩
  -- Middling numbers.
  · by_cases h2 : v ≤ 2287
    -- The first byte is 0xF0 plus something.
    · exact Or.inr ⟨240 + (v - 240) / 256, [(v - 240) % 256],
        by unfold uvar; rw [if_neg h1, if_pos h2], by omega⟩
    -- The first byte is 0xF7 plus the width.
    · exact Or.inr ⟨247 + width v, be (width v) v,
        by unfold uvar; rw [if_neg h1, if_neg h2], by omega⟩

-- The view keys' reader (`keys/view/read.rs` `uvarint`): it takes a number only in the form
-- the writer writes. The code never writes the number again to compare: it checks that a
-- form of three bytes or more, or a marker with one byte, holds a value above 2287 whose
-- first byte is not zero, which says the same and is tested against the writer.
def readUvarStrict (bs : Bytes) : Option (Nat × Bytes) :=
  -- Read it as the plain reader does.
  match readUvar bs with
  -- Take it only if writing the number again gives the bytes that were read.
  | some (v, rest) => if uvar v ++ rest = bs then some (v, rest) else none
  -- Nothing to read stays nothing.
  | none => none

-- The strict reader still reads everything the writer writes.
theorem readUvarStrict_append (v : Nat) (rest : Bytes) :
    readUvarStrict (uvar v ++ rest) = some (v, rest) := by
  -- The plain reader gives the number back, and it is written with these very bytes.
  simp [readUvarStrict, readUvar_append]

-- What the strict reader takes, the writer wrote: no other bytes read as a number.
theorem readUvarStrict_only_written {bs : Bytes} {v : Nat} {rest : Bytes}
    (h : readUvarStrict bs = some (v, rest)) : bs = uvar v ++ rest := by
  -- Open the reader.
  unfold readUvarStrict at h
  -- Look at what the plain reader said.
  split at h
  -- It read a number: look at whether the bytes were the writer's.
  · split at h
    -- They were, and the number and rest are the ones returned.
    · rename_i written
      -- The two pairs are the same.
      simp only [Option.some.injEq, Prod.mk.injEq] at h
      -- So the bytes are the ones written for `v`.
      rw [← h.1, ← h.2, written]
    -- They were not: nothing was returned.
    · exact absurd h (by simp)
  -- It read nothing: nothing was returned.
  · exact absurd h (by simp)

-- RED: the plain reader takes 7 in two bytes, which the writer never writes, so a key would
-- read back as one whose bytes are others. The strict reader refuses it.
theorem red_plain_reader_takes_a_longer_form :
    readUvar [248, 7] = some (7, []) ∧ uvar 7 ≠ [248, 7] ∧ readUvarStrict [248, 7] = none := by
  -- Each is a calculation.
  decide

-- A written number is never empty.
theorem uvar_ne_nil (v : Nat) : uvar v ≠ [] := by
  -- Look at its first byte.
  rcases uvar_shape v with ⟨_, h⟩ | ⟨b, rest, h, _⟩
  -- One byte.
  · rw [h]; exact List.cons_ne_nil _ _
  -- A first byte and more.
  · rw [h]; exact List.cons_ne_nil _ _

-- `read_doc_short_id`: a uvarint that is never zero.
def readDocShortId (bs : Bytes) : Option (Nat × Bytes) :=
  -- Read a number, and refuse zero.
  match readUvar bs with
  -- A number was read.
  | some (v, r) => if v = 0 then none else some (v, r)
  -- No number.
  | none => none

-- A nonzero document short ID reads back, leaving the rest.
theorem readDocShortId_append {v : Nat} (hv : v ≠ 0) (rest : Bytes) :
    readDocShortId (uvar v ++ rest) = some (v, rest) := by
  -- Read the number, which is not zero.
  simp [readDocShortId, readUvar_append, hv]

end ViewUvarint
