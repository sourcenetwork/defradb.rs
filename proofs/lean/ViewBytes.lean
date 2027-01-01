/-
# ViewBytes: the bytes view keys and view blocks are written in, and how they are read back

The story, in plain words. A node writes each view key and each view block as a row of
bytes, and later reads it back. Every row is built from pieces: a fixed start such as
`h/vh/`, a number, a separator byte `/`, a 32-byte grouping ID, a CID. Each kind of piece
has a writer, which turns a value into bytes, and a reader, which looks at the front of some
bytes, takes its piece off, and hands back the value and whatever bytes are left.

What must hold: reading what a writer wrote gives back exactly the value written, and leaves
exactly the bytes that followed, whatever they are. When that holds for a piece, two
different values can never be written as the same bytes, even with other bytes after them:
the piece is self-delimiting. Every view proof stands on that one fact, stated here once.

Rust this stands for:
- `crates/engine/storage/src/keys/utils/mod.rs` `SEPARATOR`: the byte `/` (47).
- `crates/engine/storage/src/backends/regolith/families.rs` `family_of`: the first family
  whose start a key starts with (`startsWith`, `dropPrefix` here).
- `crates/engine/storage/src/keys/view/read.rs` and the `parse` of `ViewGroupHeadKey`,
  `ViewEntryCountKey` and `ViewPositionKey` (`crates/engine/storage/src/keys/view/`): the view
  key decoders, each a chain of the readers defined here.
- planned: the other view key decoders, under `keys/view/`, and the view block decoders.
-/
namespace ViewBytes

-- A row of bytes. Each byte is a natural number; every writer keeps it below 256.
abbrev Bytes := List Nat

-- Two different rows of bytes that a hash gives one digest. SHA-256 has such pairs, since it
-- gives 32 bytes for rows of any length, and nobody knows one. So no proof here supposes there
-- are none: each says which two rows would have to be such a pair for its promise to fail.
def Collide {Digest : Type} (sha : Bytes → Digest) (x y : Bytes) : Prop := x ≠ y ∧ sha x = sha y

-- Two rows with one digest that are not such a pair are one row.
theorem eq_of_not_collide {Digest : Type} {sha : Bytes → Digest} {x y : Bytes}
    (h : ¬ Collide sha x y) (e : sha x = sha y) : x = y :=
  -- If they differed, they would be such a pair.
  Classical.byContradiction fun hne => h ⟨hne, e⟩

-- A 64-bit unsigned number, Rust's `u64`: at most `2 ^ 64 - 1`, so `2 ^ 64` cannot be written
-- down as one. The integers in view blocks and view messages are these, as DAG-CBOR's are.
abbrev U64 := Fin (2 ^ 64)

-- The separator byte `/`, 47, as `SEPARATOR` in keys/utils/mod.rs.
def sep : Nat := 47

-- `Reads w rd` says: read what `w` wrote, with any bytes after it,
-- and you get the value back and exactly those bytes after it.
def Reads {α : Type} (w : α → Bytes) (rd : Bytes → Option (α × Bytes)) : Prop :=
  -- For every value and every tail, reading the written value followed by the tail gives both back.
  ∀ (x : α) (rest : Bytes), rd (w x ++ rest) = some (x, rest)

-- If two values, each followed by a tail, are the same bytes, the values are equal and so are the tails.
theorem Reads.cancel {α : Type} {w : α → Bytes} {rd : Bytes → Option (α × Bytes)}
    (h : Reads w rd) {a b : α} {s t : Bytes} (e : w a ++ s = w b ++ t) : a = b ∧ s = t := by
  -- Reading the left side gives `a` and `s`.
  have ha := h a s
  -- Reading the right side gives `b` and `t`.
  have hb := h b t
  -- The two sides are the same bytes, so the first reading is also a reading of the right side.
  rw [e] at ha
  -- One reader gives one answer, so the two answers are equal.
  rw [ha] at hb
  -- Equal answers mean equal values and equal tails.
  simp only [Option.some.injEq, Prod.mk.injEq] at hb
  -- That is exactly what was claimed.
  exact hb

-- A writer that has a reader never writes two different values as the same bytes.
theorem Reads.inj {α : Type} {w : α → Bytes} {rd : Bytes → Option (α × Bytes)}
    (h : Reads w rd) {a b : α} (e : w a = w b) : a = b :=
  -- Put an empty tail after both and cancel.
  (h.cancel (s := []) (t := []) (by rw [e])).1

-- Taking as many bytes as `x` has from `x ++ r` gives `x` back.
theorem take_len_append : ∀ (x r : Bytes), (x ++ r).take x.length = x
  -- With nothing in `x`, taking nothing gives nothing.
  | [], _ => rfl
  -- With a first byte, keep it and take the rest of `x`.
  | a :: x, r => congrArg (a :: ·) (take_len_append x r)

-- Dropping as many bytes as `x` has from `x ++ r` leaves `r`.
theorem drop_len_append : ∀ (x r : Bytes), (x ++ r).drop x.length = r
  -- With nothing in `x`, nothing is dropped.
  | [], _ => rfl
  -- With a first byte, drop it and drop the rest of `x`.
  | _ :: x, r => drop_len_append x r

-- The same as `take_len_append`, for a length named by another number equal to it.
theorem take_of_length {x r : Bytes} {n : Nat} (h : x.length = n) : (x ++ r).take n = x := by
  -- Replace `n` by the length it equals.
  subst h
  -- Then it is `take_len_append`.
  exact take_len_append x r

-- The same as `drop_len_append`, for a length named by another number equal to it.
theorem drop_of_length {x r : Bytes} {n : Nat} (h : x.length = n) : (x ++ r).drop n = r := by
  -- Replace `n` by the length it equals.
  subst h
  -- Then it is `drop_len_append`.
  exact drop_len_append x r

-- If the same bytes start two rows, the rows after them are equal.
theorem append_left_cancel : ∀ (p a b : Bytes), p ++ a = p ++ b → a = b
  -- Nothing in front: the rows are already the same.
  | [], _, _, h => h
  -- A first byte in front of both: drop it and look at the rest.
  | _ :: p, a, b, h => append_left_cancel p a b (List.cons.inj h).2

/-! ## Fixed-size pieces: a docID's 16 UUID bytes, a grouping ID's 32 bytes -/

-- A piece of exactly `n` bytes.
abbrev Fixed (n : Nat) : Type := { b : Bytes // b.length = n }

-- Read `n` bytes off the front, if there are that many.
def readFixed (n : Nat) (bs : Bytes) : Option (Fixed n × Bytes) :=
  -- Enough bytes: the first `n` are the piece, the rest are left.
  if h : n ≤ bs.length then
    some (⟨bs.take n, by rw [List.length_take]; exact Nat.min_eq_left h⟩, bs.drop n)
  -- Too few bytes: nothing can be read.
  else none

-- Reading `n` bytes off a fixed piece followed by anything gives the piece and the rest.
theorem readFixed_append {n : Nat} (x : Fixed n) (rest : Bytes) :
    readFixed n (x.val ++ rest) = some (x, rest) := by
  -- The row holds at least the piece's `n` bytes.
  have hl : n ≤ (x.val ++ rest).length := by
    -- Its length is the piece's length plus the rest's.
    rw [List.length_append, x.property]
    -- And `n` is at most `n` plus anything.
    exact Nat.le_add_right n rest.length
  -- So the reader takes the first branch.
  unfold readFixed
  -- Choose that branch.
  rw [dif_pos hl]
  -- Compare the two answers part by part.
  simp only [Option.some.injEq, Prod.mk.injEq]
  -- The first `n` bytes are the piece, and dropping them leaves the rest.
  exact ⟨Subtype.ext (take_of_length x.property), drop_of_length x.property⟩

-- The fixed-size reader is a reader for the fixed-size writer.
theorem readFixed_reads (n : Nat) : Reads (fun x : Fixed n => x.val) (readFixed n) :=
  -- That is `readFixed_append`.
  fun x rest => readFixed_append x rest

-- Reading a fixed piece with nothing after it leaves nothing.
theorem readFixed_self {n : Nat} (x : Fixed n) : readFixed n x.val = some (x, []) := by
  -- It is the case of an empty tail.
  simpa using readFixed_append x []

/-! ## Starts: the fixed bytes a key family begins with -/

-- Take `p` off the front of `bs`, if `bs` starts with `p`.
def dropPrefix : Bytes → Bytes → Option Bytes
  -- Nothing to take off: all of `bs` is left.
  | [], bs => some bs
  -- Something to take off, but `bs` has ended: `bs` does not start with `p`.
  | _ :: _, [] => none
  -- Compare first bytes: equal, go on; different, `bs` does not start with `p`.
  | a :: p, b :: bs => if a = b then dropPrefix p bs else none

-- Taking `p` off `p ++ r` leaves `r`.
theorem dropPrefix_append : ∀ (p r : Bytes), dropPrefix p (p ++ r) = some r
  -- Nothing to take off.
  | [], _ => rfl
  -- The first bytes agree; take off the rest of `p`.
  | a :: p, r => by simp [dropPrefix, dropPrefix_append p r]

-- If `p` comes off `t` leaving `u`, it comes off `t ++ r` leaving `u ++ r`.
theorem dropPrefix_extend : ∀ (p t u r : Bytes), dropPrefix p t = some u →
    dropPrefix p (t ++ r) = some (u ++ r)
  -- Nothing to take off: what is left is the whole row.
  | [], t, u, r, h => by
    -- The reading of `t` was `t` itself.
    simp only [dropPrefix, Option.some.injEq] at h
    -- So the reading of `t ++ r` is `t ++ r`.
    subst h
    -- Which is what was claimed.
    rfl
  -- `t` had ended before `p`: there was no reading to extend.
  | _ :: _, [], _, _, h => by simp [dropPrefix] at h
  -- Compare first bytes as the reader does.
  | a :: p, b :: t, u, r, h => by
    -- Look at whether the first bytes agree.
    by_cases hab : a = b
    -- They agree: the reading went on with the rest, and so does the longer one.
    · simp only [dropPrefix, if_pos hab] at h
      -- Same step on the longer row, then the shorter reading extended.
      simp only [List.cons_append, dropPrefix, if_pos hab]
      -- That is the claim one byte shorter.
      exact dropPrefix_extend p t u r h
    -- They differ: there was no reading at all.
    · simp [dropPrefix, hab] at h

-- Whether `key` starts with `start`.
def startsWith (key start : Bytes) : Bool := (dropPrefix start key).isSome

-- A row starts with whatever it was built to start with.
theorem startsWith_append (s r : Bytes) : startsWith (s ++ r) s = true := by
  -- Taking `s` off leaves `r`, so there is a reading.
  simp [startsWith, dropPrefix_append]

-- If `t` starts with `s`, so does `t` with anything after it.
theorem startsWith_extend {t s : Bytes} (r : Bytes) (h : startsWith t s = true) :
    startsWith (t ++ r) s = true := by
  -- There is a reading of `t`; name it.
  unfold startsWith at h ⊢
  -- Find what is left after taking `s` off `t`.
  cases hd : dropPrefix s t with
  -- No reading contradicts the assumption.
  | none => simp [hd] at h
  -- A reading of `t` extends to a reading of `t ++ r`.
  | some u => simp [dropPrefix_extend s t u r hd]

-- `diverges s t`: at some place both rows have a byte, and the bytes differ.
def diverges : Bytes → Bytes → Bool
  -- One row has ended before any difference: they do not diverge.
  | [], _ => false
  -- Same, the other way round.
  | _ :: _, [] => false
  -- Compare first bytes: equal, look further; different, they diverge.
  | a :: s, b :: t => if a = b then diverges s t else true

-- Whether two rows diverge does not depend on which is named first.
theorem diverges_comm : ∀ (s t : Bytes), diverges s t = diverges t s
  -- Both empty, or one empty: neither way diverges.
  | [], [] => rfl
  -- One empty.
  | [], _ :: _ => rfl
  -- The other empty.
  | _ :: _, [] => rfl
  -- Both have a first byte.
  | a :: s, b :: t => by
    -- Look at whether the first bytes agree.
    by_cases hab : a = b
    -- They agree: both ways look further, and further on it holds already.
    · subst hab
      -- Both sides take the same branch.
      simp [diverges, diverges_comm s t]
    -- They differ: both ways diverge at once.
    · have hba : ¬ b = a := fun e => hab e.symm
      -- Both sides take the "different" branch.
      simp [diverges, hab, hba]

-- A row never starts with a start it diverges from, whatever follows the row.
theorem not_startsWith_of_diverges : ∀ (s t r : Bytes), diverges s t = true →
    startsWith (t ++ r) s = false
  -- An empty start never diverges.
  | [], _, _, h => by simp [diverges] at h
  -- A start that outlasts nothing never diverges.
  | _ :: _, [], _, h => by simp [diverges] at h
  -- Both have a first byte.
  | a :: s, b :: t, r, h => by
    -- Look at whether the first bytes agree.
    by_cases hab : a = b
    -- They agree: the difference is further on.
    · simp only [diverges, if_pos hab] at h
      -- The claim further on.
      have ih := not_startsWith_of_diverges s t r h
      -- The reader takes the same step.
      simp only [startsWith, List.cons_append, dropPrefix, if_pos hab] at ih ⊢
      -- And then it is the claim further on.
      exact ih
    -- They differ: the reader stops at once.
    · simp [startsWith, dropPrefix, hab]

/-! ## Lists of self-delimiting pieces, written one after another -/

-- Write each value in turn, one after another.
def writeAll {α : Type} (w : α → Bytes) : List α → Bytes
  -- No values: no bytes.
  | [] => []
  -- A value, then the rest.
  | x :: xs => w x ++ writeAll w xs

-- Read values until the bytes run out, with `fuel` bounding the number of steps.
def readAll {α : Type} (rd : Bytes → Option (α × Bytes)) : Nat → Bytes → Option (List α)
  -- No bytes left: no more values.
  | _, [] => some []
  -- Bytes left but no steps left: give up.
  | 0, _ :: _ => none
  -- Read one value, then the rest.
  | fuel + 1, b :: bs =>
    match rd (b :: bs) with
    -- The value cannot be read: the row is not a list of values.
    | none => none
    -- One value read: put it in front of the rest.
    | some (x, rest) => (readAll rd fuel rest).map (x :: ·)

-- Reading back a list of values, each nonempty and self-delimiting, gives the list,
-- given at least one step per byte.
theorem readAll_writeAll {α : Type} {w : α → Bytes} {rd : Bytes → Option (α × Bytes)}
    (h : Reads w rd) (hne : ∀ x, w x ≠ []) :
    ∀ (xs : List α) (fuel : Nat), (writeAll w xs).length ≤ fuel →
      readAll rd fuel (writeAll w xs) = some xs := by
  -- One value at a time.
  intro xs
  -- By the number of values.
  induction xs with
  -- No values: no bytes, and reading no bytes gives no values.
  | nil =>
    -- Whatever the fuel.
    intro fuel _
    -- Both fuel cases read the empty row.
    cases fuel <;> simp [writeAll, readAll]
  -- A first value, then the rest.
  | cons x xs ih =>
    -- Any fuel that covers the bytes.
    intro fuel hlen
    -- The first value writes at least one byte.
    obtain ⟨b, bs, hb⟩ : ∃ b bs, w x = b :: bs := by
      -- Look at what it writes.
      cases e : w x with
      -- Nothing is ruled out by `hne`.
      | nil => exact absurd e (hne x)
      -- A first byte and the rest.
      | cons b bs => exact ⟨b, bs, rfl⟩
    -- The whole row starts with that byte.
    have hsplit : writeAll w (x :: xs) = b :: (bs ++ writeAll w xs) := by
      -- Unfold the writer and use what the first value writes.
      simp [writeAll, hb]
    -- The reader reads the first value from that row.
    have hrd : rd (b :: (bs ++ writeAll w xs)) = some (x, writeAll w xs) := by
      -- It is the round trip of the first value.
      have := h x (writeAll w xs)
      -- Written out with the first byte in front.
      rw [hb, List.cons_append] at this
      -- That is the claim.
      exact this
    -- Rewrite the row with its first byte in front.
    rw [hsplit] at hlen ⊢
    -- Some fuel is needed, since there is at least one byte.
    cases fuel with
    -- No fuel cannot cover a nonempty row.
    | zero => simp at hlen
    -- One step reads the first value.
    | succ fuel =>
      -- The rest of the row fits the remaining fuel.
      have hrest : (writeAll w xs).length ≤ fuel := by
        -- The row is one byte, `bs`, and the rest.
        simp only [List.length_cons, List.length_append] at hlen
        -- So the rest is at most the remaining fuel.
        omega
      -- Take the step: read the first value, then read the rest.
      simp [readAll, hrd, ih fuel hrest]

/-! ## Byte order: how a store compares keys and how parents are sorted -/

-- `lexLe a b`: `a` comes no later than `b` when compared byte by byte, a shorter row first
-- when one row starts the other (the `memcmp` order of raw keys and of binary CIDs).
def lexLe : Bytes → Bytes → Bool
  -- An empty row comes first.
  | [], _ => true
  -- A nonempty row never comes before an empty one.
  | _ :: _, [] => false
  -- A smaller first byte comes first; equal first bytes compare the rest.
  | a :: s, b :: t => decide (a < b) || (decide (a = b) && lexLe s t)

-- Any two rows can be compared: one comes no later than the other.
theorem lexLe_total : ∀ (a b : Bytes), (lexLe a b || lexLe b a) = true
  -- An empty row comes first.
  | [], _ => by simp [lexLe]
  -- An empty row comes first, the other way round.
  | _ :: _, [] => by simp [lexLe]
  -- Both have a first byte.
  | x :: a, y :: b => by
    -- Spell out the comparison in plain logic.
    simp only [lexLe, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
    -- The rest compares one way or the other.
    have ih := lexLe_total a b
    -- In plain logic too.
    simp only [Bool.or_eq_true] at ih
    -- Compare the first bytes.
    rcases Nat.lt_trichotomy x y with hxy | hxy | hxy
    -- Smaller first byte: it comes first.
    · exact Or.inl (Or.inl hxy)
    -- Equal first bytes: the rest decides.
    · subst hxy
      -- Whichever way the rest compares.
      rcases ih with ih | ih
      -- The left row comes first.
      · exact Or.inl (Or.inr ⟨rfl, ih⟩)
      -- The right row comes first.
      · exact Or.inr (Or.inr ⟨rfl, ih⟩)
    -- Larger first byte: the other row comes first.
    · exact Or.inr (Or.inl hxy)

-- If `a` comes no later than `b` and `b` no later than `c`, then `a` no later than `c`.
theorem lexLe_trans : ∀ (a b c : Bytes), lexLe a b = true → lexLe b c = true → lexLe a c = true
  -- An empty row comes first.
  | [], _, _, _, _ => by simp [lexLe]
  -- `b` empty, `a` not: impossible.
  | _ :: _, [], _, h, _ => by simp [lexLe] at h
  -- `c` empty, `b` not: impossible.
  | _ :: _, _ :: _, [], _, h => by simp [lexLe] at h
  -- All three have a first byte.
  | x :: a, y :: b, z :: c, h1, h2 => by
    -- Spell out the comparisons in plain logic.
    simp only [lexLe, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq] at h1 h2 ⊢
    -- How `a` compares with `b`, and `b` with `c`.
    rcases h1 with h1 | ⟨rfl, h1⟩ <;> rcases h2 with h2 | ⟨rfl, h2⟩
    -- Smaller, then smaller: smaller.
    · exact Or.inl (Nat.lt_trans h1 h2)
    -- Smaller, then equal: smaller.
    · exact Or.inl h1
    -- Equal, then smaller: smaller.
    · exact Or.inl h2
    -- Equal, then equal: the rests decide.
    · exact Or.inr ⟨rfl, lexLe_trans a b c h1 h2⟩

-- Two rows that each come no later than the other are the same row.
theorem lexLe_antisymm : ∀ (a b : Bytes), lexLe a b = true → lexLe b a = true → a = b
  -- Both empty.
  | [], [], _, _ => rfl
  -- A nonempty row never comes before an empty one.
  | [], _ :: _, _, h => by simp [lexLe] at h
  -- The same, the other way round.
  | _ :: _, [], h, _ => by simp [lexLe] at h
  -- Both have a first byte.
  | x :: a, y :: b, h1, h2 => by
    -- Spell out the comparisons in plain logic.
    simp only [lexLe, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq] at h1 h2
    -- How `a` compares with `b`.
    rcases h1 with h1 | ⟨rfl, h1⟩
    -- A smaller first byte cannot also be larger or equal.
    · exfalso
      -- Whichever way the other comparison went.
      rcases h2 with h2 | ⟨h2, _⟩ <;> omega
    -- Equal first bytes: the rests must be equal too.
    · rcases h2 with h2 | ⟨_, h2⟩
      -- A byte is never smaller than itself.
      · exact absurd h2 (Nat.lt_irrefl _)
      -- The rests each come no later than the other.
      · rw [lexLe_antisymm a b h1 h2]

end ViewBytes
