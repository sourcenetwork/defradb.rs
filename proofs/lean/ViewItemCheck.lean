import ViewBytes

/-
# ViewItemCheck: a received view item is checked where it lies

The story, in plain words. A node receives a view item from a peer: a row of bytes that
should be one output document, written in the one form every node writes it in. It must
refuse any other form, or one document could go round under two names.

It used to check that by building the document in memory, writing it again, and comparing the
bytes. Building is dangerous: a null is one byte on the wire and about a hundred in memory,
and an object with one field takes over a thousand, so a peer could make a small message cost
gigabytes.

So the reader only walks over the bytes. It looks at each value's first byte, steps over it,
and keeps a count. What must never happen: it takes bytes no writer writes, or refuses bytes
a writer wrote. This file proves both:
- bytes it takes are exactly what the writer writes for some document (`read_sound`), so a
  document has one accepted form (`one_form`);
- it takes whatever the writer writes of a document within its rules (`read_complete`);
- it counts at most one value per byte (`count_le_length`), and the limit on that count
  refuses no list of floats an item of 16 MiB can carry (`float_list_within_cap`).

Here the reader hands back the document it walked over, so that the proofs can name it. The
code keeps only the count, how deep it is, and the last key of each object it is inside.
How deep an output may be is `ViewOutputDepth.lean`'s.

Rust anchors:
  `read`      crates/foundation/defra-core/src/view_block/canonical.rs Reader::output
  `readHead`  crates/foundation/defra-core/src/view_block/canonical.rs Reader::head
  `enc`       crates/foundation/defra-core/src/view_block/cbor.rs value
  `head`      crates/foundation/defra-core/src/block_encode.rs head
  `cap`       crates/foundation/defra-core/src/view_block/output.rs MAX_OUTPUT_VALUES

The reader of a group header (`Reader` in `GroupHeader::accept`) takes its fields through the
same `readHead`.
-/
namespace ViewItemCheck

open ViewBytes

/-! ## Numbers -/

-- Writing `n` in `k` bytes, the largest part first.
def be : Nat → Nat → Bytes
  -- No bytes: nothing.
  | 0, _ => []
  -- The part worth `256 ^ k`, then the rest in `k` bytes.
  | k + 1, n => n / 256 ^ k :: be k (n % 256 ^ k)

-- Reading `k` bytes as a number, `acc` being what the bytes before them gave.
def readBe : Nat → Nat → Bytes → Option (Nat × Bytes)
  -- No bytes left to read.
  | 0, acc, b => some (acc, b)
  -- The bytes end too soon.
  | _ + 1, _, [] => none
  -- One byte more.
  | k + 1, acc, x :: b => if x < 256 then readBe k (acc * 256 + x) b else none

/-- Reading what was written gives the number back, and the bytes after it. -/
theorem readBe_be (k : Nat) :
    -- For any number that fits `k` bytes.
    ∀ acc n r, n < 256 ^ k → readBe k acc (be k n ++ r) = some (acc * 256 ^ k + n, r) := by
  -- Byte by byte.
  induction k with
  -- No bytes: the number is 0.
  | zero => intro acc n r h; simp at h; simp [be, readBe, h]
  | succ k ih =>
    intro acc n r h
    -- What one more byte is worth.
    have pos : 0 < 256 ^ k := Nat.pow_pos (by decide)
    -- The first part is one byte.
    have small : n / 256 ^ k < 256 := by
      rw [Nat.div_lt_iff_lt_mul pos]
      rw [Nat.pow_succ] at h
      omega
    -- The rest fits the other bytes.
    have rest := ih (acc * 256 + n / 256 ^ k) (n % 256 ^ k) r (Nat.mod_lt _ pos)
    -- The number is its first part and the rest.
    have split := Nat.div_add_mod n (256 ^ k)
    simp only [be, List.cons_append, readBe, small, if_true, rest]
    -- So the sums agree.
    congr 2
    rw [Nat.pow_succ, Nat.add_mul, Nat.mul_comm (n / 256 ^ k), Nat.mul_assoc,
      Nat.mul_comm 256 (256 ^ k)]
    omega

/-- Bytes read as a number are the ones written for it. -/
theorem readBe_sound (k : Nat) :
    ∀ acc b v r, readBe k acc b = some (v, r) →
      -- There is the number the `k` bytes hold, and they are how it is written.
      ∃ n, n < 256 ^ k ∧ v = acc * 256 ^ k + n ∧ b = be k n ++ r := by
  -- Byte by byte.
  induction k with
  -- No bytes: the number is 0.
  | zero =>
    intro acc b v r h
    simp only [readBe, Option.some.injEq, Prod.mk.injEq] at h
    exact ⟨0, by simp, by simp [h.1], by simp [be, h.2]⟩
  | succ k ih =>
    intro acc b v r h
    -- There is a byte, or the read failed.
    cases b with
    | nil => simp [readBe] at h
    | cons x b =>
      simp only [readBe] at h
      split at h
      · rename_i small
        -- The other bytes hold `n`.
        obtain ⟨n, fits, value, bytes⟩ := ih _ _ _ _ h
        have pos : 0 < 256 ^ k := Nat.pow_pos (by decide)
        -- All of them hold `x` times what the first byte is worth, and `n`.
        refine ⟨x * 256 ^ k + n, ?_, ?_, ?_⟩
        -- That fits one byte more.
        · have := Nat.mul_le_mul_right (256 ^ k) (Nat.succ_le_of_lt small)
          rw [Nat.pow_succ, Nat.mul_comm (256 ^ k)]
          rw [Nat.succ_mul] at this
          omega
        -- It is the number read.
        · rw [value, Nat.pow_succ, Nat.add_mul, Nat.mul_assoc, Nat.mul_comm 256 (256 ^ k)]
          omega
        -- And writing it gives `x` first, then the rest.
        · have first : (x * 256 ^ k + n) / 256 ^ k = x := by
            rw [Nat.mul_comm, Nat.mul_add_div pos, Nat.div_eq_of_lt fits]
            omega
          have rest : (x * 256 ^ k + n) % 256 ^ k = n := by
            rw [Nat.mul_comm, Nat.mul_add_mod, Nat.mod_eq_of_lt fits]
          simp only [be, first, rest, List.cons_append, bytes]
      -- A byte of 256 or more is none.
      · simp at h

/-! ## Heads: what a value is, and how long -/

-- Writing a head: the kind `m` and the number `n`, in as few bytes as `n` needs.
def head (m n : Nat) : Bytes :=
  -- In the first byte.
  if n < 24 then [m * 32 + n]
  -- In one byte after it.
  else if n < 256 then (m * 32 + 24) :: be 1 n
  -- In two.
  else if n < 65536 then (m * 32 + 25) :: be 2 n
  -- In four.
  else if n < 4294967296 then (m * 32 + 26) :: be 4 n
  -- In eight.
  else (m * 32 + 27) :: be 8 n

-- Reading the `k` bytes of a number after a head's first byte, refused when the number is
-- below `least` and so had a shorter form.
def wide (m k least : Nat) (b : Bytes) : Option (Nat × Nat × Bytes) :=
  match readBe k 0 b with
  | some (n, r) => if least ≤ n then some (m, n, r) else none
  | none => none

-- Reading a head: its kind, its number and the bytes after it.
def readHead : Bytes → Option (Nat × Nat × Bytes)
  -- Nothing to read.
  | [] => none
  | x :: b =>
    -- The number is in the first byte itself.
    if x % 32 < 24 then some (x / 32, x % 32, b)
    -- Or in one, two, four or eight bytes after it.
    else if x % 32 = 24 then wide (x / 32) 1 24 b
    else if x % 32 = 25 then wide (x / 32) 2 256 b
    else if x % 32 = 26 then wide (x / 32) 4 65536 b
    else if x % 32 = 27 then wide (x / 32) 8 4294967296 b
    -- Any other first byte means a length not given, which no writer writes.
    else none

/-- Reading a written head gives back its kind and number. -/
theorem readHead_head (m n : Nat) (r : Bytes) (fits : n < 2 ^ 64) :
    readHead (head m n ++ r) = some (m, n, r) := by
  -- A head's first byte gives back the kind and how long the number is.
  have kind : ∀ i, i < 32 → (m * 32 + i) / 32 = m ∧ (m * 32 + i) % 32 = i := by
    intro i h; omega
  unfold head
  -- One case for each length.
  split
  · rename_i h
    simp [readHead, kind n (by omega), h]
  split
  · simp only [List.cons_append, readHead, kind 24 (by decide), wide, readBe_be 1 0 n r (by omega)]
    simp; omega
  split
  · simp only [List.cons_append, readHead, kind 25 (by decide), wide, readBe_be 2 0 n r (by omega)]
    simp; omega
  split
  · simp only [List.cons_append, readHead, kind 26 (by decide), wide, readBe_be 4 0 n r (by omega)]
    simp; omega
  · simp only [List.cons_append, readHead, kind 27 (by decide), wide, readBe_be 8 0 n r (by omega)]
    simp; omega

/-- What `wide` takes is the number in `k` bytes, and no smaller than `least`. -/
theorem wide_sound {m k least m' n : Nat} {b r : Bytes} (h : wide m k least b = some (m', n, r)) :
    m' = m ∧ least ≤ n ∧ n < 256 ^ k ∧ b = be k n ++ r := by
  unfold wide at h
  split at h
  · rename_i v s eq
    split at h
    · rename_i large
      simp only [Option.some.injEq, Prod.mk.injEq] at h
      -- The bytes read are the number's.
      obtain ⟨n', fits, value, bytes⟩ := readBe_sound k 0 b v s eq
      obtain ⟨rfl, rfl, rfl⟩ := h
      simp only [Nat.zero_mul, Nat.zero_add] at value
      subst value
      exact ⟨rfl, large, fits, bytes⟩
    · simp at h
  · simp at h

/-- A head taken is the one a writer writes: no longer form of a number passes. -/
theorem readHead_sound {b r : Bytes} {m n : Nat} (h : readHead b = some (m, n, r)) :
    b = head m n ++ r ∧ n < 2 ^ 64 := by
  cases b with
  | nil => simp [readHead] at h
  | cons x b =>
    -- The first byte is its kind and its low part.
    have parts : x / 32 * 32 + x % 32 = x := by omega
    simp only [readHead] at h
    split at h
    -- The number is in the first byte.
    · rename_i low
      simp only [Option.some.injEq, Prod.mk.injEq] at h
      obtain ⟨rfl, rfl, rfl⟩ := h
      exact ⟨by simp [head, low, parts], by omega⟩
    split at h
    -- In one byte after it: not below 24, so the writer uses one byte too.
    · rename_i info
      obtain ⟨rfl, least, most, rfl⟩ := wide_sound h
      refine ⟨?_, by omega⟩
      unfold head
      rw [if_neg (by omega), if_pos (by omega), ← info, parts, List.cons_append]
    split at h
    -- In two.
    · rename_i info
      obtain ⟨rfl, least, most, rfl⟩ := wide_sound h
      refine ⟨?_, by omega⟩
      unfold head
      rw [if_neg (by omega), if_neg (by omega), if_pos (by omega), ← info, parts, List.cons_append]
    split at h
    -- In four.
    · rename_i info
      obtain ⟨rfl, least, most, rfl⟩ := wide_sound h
      refine ⟨?_, by omega⟩
      unfold head
      rw [if_neg (by omega), if_neg (by omega), if_neg (by omega), if_pos (by omega), ← info,
        parts, List.cons_append]
    split at h
    -- In eight.
    · rename_i info
      obtain ⟨rfl, least, most, rfl⟩ := wide_sound h
      refine ⟨?_, by omega⟩
      unfold head
      rw [if_neg (by omega), if_neg (by omega), if_neg (by omega), if_neg (by omega), ← info,
        parts, List.cons_append]
    · simp at h

/-! ## Documents -/

-- A value of an output, and the insides of arrays and objects, as one kind of tree.
inductive V where
  -- False, true or null, by its byte.
  | lit (b : Nat)
  -- A float, by its 64 bits.
  | float (bits : Nat)
  -- An integer from 0 up.
  | uint (n : Nat)
  -- The integer `-1 - n`.
  | nint (n : Nat)
  -- A text.
  | text (t : Bytes)
  -- An array, by its insides.
  | arr (items : V)
  -- An object, by its insides.
  | map (entries : V)
  -- The end of an array's or object's insides.
  | nil
  -- One value of an array, then the others.
  | item (v rest : V)
  -- One field of an object, its key and value, then the others.
  | entry (k : Bytes) (v rest : V)

-- How many values or fields the insides of an array or object hold.
def len : V → Nat
  -- One more than the others.
  | .item _ rest => 1 + len rest
  | .entry _ _ rest => 1 + len rest
  -- None at the end.
  | _ => 0

-- What the writer writes.
def enc : V → Bytes
  -- Its byte.
  | .lit b => [b]
  -- The byte 0xfb, then the bits in eight bytes.
  | .float bits => 0xfb :: be 8 bits
  -- A head of kind 0, and of kind 1.
  | .uint n => head 0 n
  | .nint n => head 1 n
  -- A head of kind 3 with its length, then its bytes.
  | .text t => head 3 t.length ++ t
  -- A head of kind 4 with how many there are, then each.
  | .arr items => head 4 (len items) ++ enc items
  -- The same of kind 5.
  | .map entries => head 5 (len entries) ++ enc entries
  -- The end is not written.
  | .nil => []
  -- The value, then the others.
  | .item v rest => enc v ++ enc rest
  -- The key as a text, its value, then the others.
  | .entry k v rest => head 3 k.length ++ k ++ enc v ++ enc rest

-- How many values there are, an array or object and each value in it counting one.
def count : V → Nat
  -- The array or object itself, and its insides.
  | .arr items => 1 + count items
  | .map entries => 1 + count entries
  -- The end is no value.
  | .nil => 0
  -- The value, and the others. A key is part of its value's field.
  | .item v rest => count v + count rest
  | .entry _ v rest => count v + count rest
  -- Any other value is one.
  | _ => 1

-- What the reader expects next.
inductive Mode where
  -- One value.
  | one
  -- So many values of an array.
  | items (n : Nat)
  -- So many fields of an object, after the key `prev` when there was one.
  | entries (n : Nat) (prev : Option Bytes)

-- The rules the reader is given, left open here: which bytes are a text (UTF-8), which bits
-- are a float a block may hold (finite, and not `-0.0`), and when one key comes after another
-- (longer, or as long and later byte by byte).
structure Rules where
  text : Bytes → Bool
  float : Nat → Bool
  after : Bytes → Bytes → Bool

-- Whether the key `k` may follow the one before it, if there was one.
def follows (rules : Rules) : Option Bytes → Bytes → Bool
  | none, _ => true
  | some prev, k => rules.after prev k

-- Reading a text of `n` bytes.
def readText (rules : Rules) (n : Nat) (b : Bytes) : Option (Bytes × Bytes) :=
  -- There are that many, and they are a text.
  if n ≤ b.length ∧ rules.text (b.take n) = true then some (b.take n, b.drop n) else none

-- The reader. `fuel` only tells Lean that it ends: the code goes on until the bytes do.
def read (rules : Rules) : Nat → Mode → Bytes → Option (V × Bytes)
  | 0, _, _ => none
  -- One value: nothing there.
  | _ + 1, .one, [] => none
  | fuel + 1, .one, x :: b =>
    -- False, true or null.
    if x = 0xf4 ∨ x = 0xf5 ∨ x = 0xf6 then some (.lit x, b)
    -- A float: always eight bytes.
    else if x = 0xfb then
      match readBe 8 0 b with
      | some (bits, r) => if rules.float bits = true then some (.float bits, r) else none
      | none => none
    -- Anything else starts with a head.
    else match readHead (x :: b) with
      | none => none
      | some (m, n, r) =>
        -- An integer from 0 up.
        if m = 0 then some (.uint n, r)
        -- A negative one, no lower than an `i64` goes.
        else if m = 1 then if n < 2 ^ 63 then some (.nint n, r) else none
        -- A text.
        else if m = 3 then
          match readText rules n r with
          | some (t, r) => some (.text t, r)
          | none => none
        -- An array.
        else if m = 4 then
          match read rules fuel (.items n) r with
          | some (v, r) => some (.arr v, r)
          | none => none
        -- An object.
        else if m = 5 then
          match read rules fuel (.entries n none) r with
          | some (v, r) => some (.map v, r)
          | none => none
        -- A byte string, a link or anything else has no place in an output.
        else none
  -- No more values, or fields.
  | _ + 1, .items 0, b => some (.nil, b)
  | _ + 1, .entries 0 _, b => some (.nil, b)
  -- One value of an array, then the others.
  | fuel + 1, .items (n + 1), b =>
    match read rules fuel .one b with
    | none => none
    | some (v, r) =>
      match read rules fuel (.items n) r with
      | some (rest, r) => some (.item v rest, r)
      | none => none
  -- One field of an object: its key, its value, then the others.
  | fuel + 1, .entries (n + 1) prev, b =>
    match readHead b with
    | none => none
    | some (m, size, r) =>
      -- A key is a text.
      if m = 3 then
        match readText rules size r with
        | none => none
        | some (k, r) =>
          -- It comes after the key before it.
          if follows rules prev k = true then
            match read rules fuel .one r with
            | none => none
            | some (v, r) =>
              match read rules fuel (.entries n (some k)) r with
              | some (rest, r) => some (.entry k v rest, r)
              | none => none
          else none
      else none

-- How many values or fields a mode asks for, if it says.
def asks : Mode → V → Prop
  | .one, _ => True
  | .items n, v => len v = n
  | .entries n _, v => len v = n

/-- A text read is as long as it was said to be, and lies at the front of the bytes. -/
theorem readText_sound {rules : Rules} {n : Nat} {b t r : Bytes}
    (h : readText rules n b = some (t, r)) : t.length = n ∧ b = t ++ r := by
  unfold readText at h
  split at h
  · rename_i ok
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨rfl, rfl⟩ := h
    exact ⟨by simp [Nat.min_eq_left ok.1], (List.take_append_drop n b).symm⟩
  · simp at h

/-- What the reader takes is what the writer writes: the bytes are some document's, written
the one way, and then whatever follows it. -/
theorem read_sound (rules : Rules) (fuel : Nat) :
    ∀ mode b v r, read rules fuel mode b = some (v, r) → b = enc v ++ r ∧ asks mode v := by
  -- Step by step.
  induction fuel with
  -- Without a step, nothing is taken.
  | zero => intro mode b v r h; simp [read] at h
  | succ fuel ih =>
    intro mode b v r h
    cases mode with
    -- One value.
    | one =>
      cases b with
      | nil => simp [read] at h
      | cons x b =>
        simp only [read] at h
        split at h
        -- False, true or null.
        · simp only [Option.some.injEq, Prod.mk.injEq] at h
          obtain ⟨rfl, rfl⟩ := h
          exact ⟨rfl, trivial⟩
        split at h
        -- A float.
        · rename_i first
          split at h
          · rename_i bits s eq
            split at h
            · simp only [Option.some.injEq, Prod.mk.injEq] at h
              obtain ⟨rfl, rfl⟩ := h
              obtain ⟨n, _, value, bytes⟩ := readBe_sound 8 0 _ _ _ eq
              simp only [Nat.zero_mul, Nat.zero_add] at value
              subst value
              exact ⟨by simp [enc, first, bytes], trivial⟩
            · simp at h
          · simp at h
        -- A value with a head.
        split at h
        · simp at h
        · rename_i m n s eq
          obtain ⟨bytes, _⟩ := readHead_sound eq
          rw [bytes]
          split at h
          · rename_i kind
            simp only [Option.some.injEq, Prod.mk.injEq] at h
            obtain ⟨rfl, rfl⟩ := h
            exact ⟨by simp [enc, kind], trivial⟩
          split at h
          · rename_i kind
            split at h
            · simp only [Option.some.injEq, Prod.mk.injEq] at h
              obtain ⟨rfl, rfl⟩ := h
              exact ⟨by simp [enc, kind], trivial⟩
            · simp at h
          split at h
          · rename_i kind
            split at h
            · rename_i t u eqt
              simp only [Option.some.injEq, Prod.mk.injEq] at h
              obtain ⟨rfl, rfl⟩ := h
              obtain ⟨size, text⟩ := readText_sound eqt
              exact ⟨by simp [enc, kind, size, text], trivial⟩
            · simp at h
          split at h
          · rename_i kind
            split at h
            · rename_i w u eqi
              simp only [Option.some.injEq, Prod.mk.injEq] at h
              obtain ⟨rfl, rfl⟩ := h
              obtain ⟨inside, size⟩ := ih _ _ _ _ eqi
              simp only [asks] at size
              exact ⟨by simp [enc, kind, size, inside], trivial⟩
            · simp at h
          split at h
          · rename_i kind
            split at h
            · rename_i w u eqi
              simp only [Option.some.injEq, Prod.mk.injEq] at h
              obtain ⟨rfl, rfl⟩ := h
              obtain ⟨inside, size⟩ := ih _ _ _ _ eqi
              simp only [asks] at size
              exact ⟨by simp [enc, kind, size, inside], trivial⟩
            · simp at h
          · simp at h
    -- The values of an array.
    | items n =>
      cases n with
      | zero =>
        simp only [read, Option.some.injEq, Prod.mk.injEq] at h
        obtain ⟨rfl, rfl⟩ := h
        exact ⟨rfl, rfl⟩
      | succ n =>
        simp only [read] at h
        split at h
        · simp at h
        · rename_i w s eqv
          split at h
          · rename_i rest u eqr
            simp only [Option.some.injEq, Prod.mk.injEq] at h
            obtain ⟨rfl, rfl⟩ := h
            obtain ⟨first, _⟩ := ih _ _ _ _ eqv
            obtain ⟨others, size⟩ := ih _ _ _ _ eqr
            simp only [asks] at size
            refine ⟨by simp [enc, first, others], ?_⟩
            simp only [asks, len, size]; omega
          · simp at h
    -- The fields of an object.
    | entries n prev =>
      cases n with
      | zero =>
        simp only [read, Option.some.injEq, Prod.mk.injEq] at h
        obtain ⟨rfl, rfl⟩ := h
        exact ⟨rfl, rfl⟩
      | succ n =>
        simp only [read] at h
        split at h
        · simp at h
        · rename_i m size s eqh
          obtain ⟨bytes, _⟩ := readHead_sound eqh
          split at h
          · rename_i kind
            split at h
            · simp at h
            · rename_i k t eqk
              obtain ⟨long, text⟩ := readText_sound eqk
              split at h
              · split at h
                · simp at h
                · rename_i w u eqv
                  split at h
                  · rename_i rest z eqr
                    simp only [Option.some.injEq, Prod.mk.injEq] at h
                    obtain ⟨rfl, rfl⟩ := h
                    obtain ⟨first, _⟩ := ih _ _ _ _ eqv
                    obtain ⟨others, many⟩ := ih _ _ _ _ eqr
                    simp only [asks] at many
                    refine ⟨by simp [enc, bytes, kind, text, long, first, others], ?_⟩
                    simp only [asks, len, many]; omega
                  · simp at h
              · simp at h
          · simp at h

/-- A document has one accepted form: two rows of bytes the reader takes as the same document
are the same bytes. -/
theorem one_form (rules : Rules) {f g : Nat} {a b : Bytes} {v : V}
    (ha : read rules f .one a = some (v, [])) (hb : read rules g .one b = some (v, [])) :
    a = b :=
  -- Both are what the writer writes for it.
  (read_sound rules f _ _ _ _ ha).1.trans (read_sound rules g _ _ _ _ hb).1.symm

-- What a document must be for the reader to take it, in each mode: what the writer checks.
def Good (rules : Rules) : Mode → V → Prop
  -- Values of each kind, each number within 64 bits.
  | .one, .lit b => b = 0xf4 ∨ b = 0xf5 ∨ b = 0xf6
  | .one, .float bits => bits < 2 ^ 64 ∧ rules.float bits = true
  | .one, .uint n => n < 2 ^ 64
  | .one, .nint n => n < 2 ^ 63
  | .one, .text t => t.length < 2 ^ 64 ∧ rules.text t = true
  | .one, .arr items => len items < 2 ^ 64 ∧ Good rules (.items (len items)) items
  | .one, .map entries => len entries < 2 ^ 64 ∧ Good rules (.entries (len entries) none) entries
  -- The insides of an array: as many values as its head says.
  | .items 0, .nil => True
  | .items (n + 1), .item v rest => Good rules .one v ∧ Good rules (.items n) rest
  -- Of an object: each key a text that comes after the one before.
  | .entries 0 _, .nil => True
  | .entries (n + 1) prev, .entry k v rest =>
    k.length < 2 ^ 64 ∧ rules.text k = true ∧ follows rules prev k = true ∧
      Good rules .one v ∧ Good rules (.entries n (some k)) rest
  -- Nothing else.
  | _, _ => False

-- How many steps reading a document takes.
def steps : V → Nat
  | .arr items => 1 + steps items
  | .map entries => 1 + steps entries
  | .item v rest => 1 + steps v + steps rest
  | .entry _ v rest => 1 + steps v + steps rest
  | _ => 1

/-- A written text is read back. -/
theorem readText_text (rules : Rules) (t r : Bytes) (ok : rules.text t = true) :
    readText rules t.length (t ++ r) = some (t, r) := by
  simp [readText, ok]

/-- A head of a kind up to 5 starts with none of the bytes that stand for false, true, null
or a float. -/
theorem head_first (m n : Nat) (small : m ≤ 5) :
    ∃ x b, head m n = x :: b ∧ ¬(x = 0xf4 ∨ x = 0xf5 ∨ x = 0xf6) ∧ x ≠ 0xfb := by
  unfold head
  -- Its first byte is at most `5 * 32 + 27`.
  split
  · exact ⟨_, _, rfl, by omega, by omega⟩
  split
  · exact ⟨_, _, rfl, by omega, by omega⟩
  split
  · exact ⟨_, _, rfl, by omega, by omega⟩
  split
  · exact ⟨_, _, rfl, by omega, by omega⟩
  · exact ⟨_, _, rfl, by omega, by omega⟩

/-- A value with a head is read by its head. -/
theorem read_headed (rules : Rules) (fuel m n : Nat) (r : Bytes) (small : m ≤ 5)
    (fits : n < 2 ^ 64) :
    read rules (fuel + 1) .one (head m n ++ r) =
      -- The same choice as the reader's, with the head already read.
      (if m = 0 then some (.uint n, r)
        else if m = 1 then if n < 2 ^ 63 then some (.nint n, r) else none
        else if m = 3 then
          match readText rules n r with
          | some (t, r) => some (.text t, r)
          | none => none
        else if m = 4 then
          match read rules fuel (.items n) r with
          | some (v, r) => some (.arr v, r)
          | none => none
        else if m = 5 then
          match read rules fuel (.entries n none) r with
          | some (v, r) => some (.map v, r)
          | none => none
        else none) := by
  -- Its first byte leads to the head.
  obtain ⟨x, b, eq, notLit, notFloat⟩ := head_first m n small
  have back := readHead_head m n r fits
  rw [eq, List.cons_append] at back ⊢
  simp only [read, if_neg notLit, if_neg notFloat, back]

/-- The reader takes whatever the writer writes of a document within the rules, and leaves
what follows it. -/
theorem read_complete (rules : Rules) (v : V) :
    ∀ mode fuel r, Good rules mode v → steps v ≤ fuel →
      read rules fuel mode (enc v ++ r) = some (v, r) := by
  -- Part by part.
  induction v with
  | lit b =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one => simp only [Good] at good; simp [enc, read, good]
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n <;> simp [Good] at good
  | float bits =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one =>
        simp only [Good] at good
        have back := readBe_be 8 0 bits r (by omega)
        simp [enc, read, back, good.2]
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n <;> simp [Good] at good
  | uint n =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one =>
        simp only [Good] at good
        simp only [enc, read_headed rules fuel 0 n r (by decide) good, if_true]
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n <;> simp [Good] at good
  | nint n =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one =>
        simp only [Good] at good
        rw [enc, read_headed rules fuel 1 n r (by decide) (by omega)]
        simp [good]
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n <;> simp [Good] at good
  | text t =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one =>
        simp only [Good] at good
        rw [enc, List.append_assoc, read_headed rules fuel 3 _ _ (by decide) good.1]
        simp [readText_text rules t r good.2]
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n <;> simp [Good] at good
  | arr items ih =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one =>
        simp only [Good] at good
        simp only [steps] at enough
        rw [enc, List.append_assoc, read_headed rules fuel 4 _ _ (by decide) good.1]
        simp [ih _ fuel r good.2 (by omega)]
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n <;> simp [Good] at good
  | map entries ih =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one =>
        simp only [Good] at good
        simp only [steps] at enough
        rw [enc, List.append_assoc, read_headed rules fuel 5 _ _ (by decide) good.1]
        simp [ih _ fuel r good.2 (by omega)]
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n <;> simp [Good] at good
  | nil =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp [steps] at enough
    | succ fuel =>
      cases mode with
      | one => simp [Good] at good
      | items n => cases n with
        | zero => simp [enc, read]
        | succ n => simp [Good] at good
      | entries n p => cases n with
        | zero => simp [enc, read]
        | succ n => simp [Good] at good
  | item v rest ihv ihr =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp only [steps] at enough; omega
    | succ fuel =>
      simp only [steps] at enough
      cases mode with
      | one => simp [Good] at good
      | items n => cases n with
        | zero => simp [Good] at good
        | succ n =>
          simp only [Good] at good
          simp only [enc, List.append_assoc, read, ihv _ fuel _ good.1 (by omega),
            ihr _ fuel _ good.2 (by omega)]
      | entries n p => cases n <;> simp [Good] at good
  | entry k v rest ihv ihr =>
    intro mode fuel r good enough
    cases fuel with
    | zero => simp only [steps] at enough; omega
    | succ fuel =>
      simp only [steps] at enough
      cases mode with
      | one => simp [Good] at good
      | items n => cases n <;> simp [Good] at good
      | entries n p => cases n with
        | zero => simp [Good] at good
        | succ n =>
          simp only [Good] at good
          obtain ⟨size, text, order, goodv, goodr⟩ := good
          simp only [enc, List.append_assoc, read, readHead_head 3 _ _ size, if_true,
            readText_text rules k _ text, order, ihv _ fuel _ goodv (by omega),
            ihr _ fuel _ goodr (by omega)]

/-! ## Counting values -/

-- The most values an output may hold.
def cap : Nat := 2000000

-- The most bytes of an item a peer can send: 16 MiB.
def mostBytes : Nat := 16777216

/-- A head is at least one byte. -/
theorem head_length (m n : Nat) : 1 ≤ (head m n).length := by
  unfold head
  -- Every form has its first byte.
  repeat' split
  all_goals simp

/-- There is at most one value for every byte, so counting ends with the bytes. -/
theorem count_le_length (v : V) : count v ≤ (enc v).length := by
  -- Part by part: each value has a byte of its own.
  induction v with
  | lit b => simp [count, enc]
  | float bits => simp [count, enc]
  | uint n => simpa [count, enc] using head_length 0 n
  | nint n => simpa [count, enc] using head_length 1 n
  | text t => have := head_length 3 t.length; simp [count, enc]; omega
  | arr items ih => have := head_length 4 (len items); simp [count, enc]; omega
  | map entries ih => have := head_length 5 (len entries); simp [count, enc]; omega
  | nil => simp [count, enc]
  | item v rest ihv ihr => simp [count, enc]; omega
  | entry k v rest ihv ihr => simp [count, enc]; omega

-- The insides of an array of floats.
def floats : List Nat → V
  | [] => .nil
  | bits :: rest => .item (.float bits) (floats rest)

/-- Each float takes nine bytes, and is one value. -/
theorem floats_size (list : List Nat) :
    (enc (floats list)).length = 9 * list.length ∧ count (floats list) = list.length := by
  -- Float by float.
  induction list with
  | nil => simp [floats, enc, count]
  | cons bits rest ih => simp [floats, enc, count, be, ih.1, ih.2]; omega

/-- No output that is a list of floats is refused for its count when an item can carry it: the
output, its one list and every float are within the limit. -/
theorem float_list_within_cap (list : List Nat)
    (fits : (enc (floats list)).length ≤ mostBytes) :
    1 + count (.arr (floats list)) ≤ cap := by
  -- Nine bytes each leaves room for fewer than 1,900,000.
  have size := floats_size list
  simp only [count, size.2, cap, mostBytes] at *
  omega

/-! ## RED: what goes wrong without the rules -/

-- RED: a limit of 1,000,000 values would refuse a list of 1,500,000 floats an item can carry.
theorem red_smaller_cap (list : List Nat) (many : list.length = 1500000) :
    (enc (floats list)).length ≤ mostBytes ∧ 1000000 < count (floats list) := by
  -- It is 13,500,000 bytes.
  have size := floats_size list
  simp only [size.1, size.2, many, mostBytes]
  omega

-- RED: the head reader with no check for a shorter form.
def looseHead : Bytes → Option (Nat × Nat × Bytes)
  | [] => none
  | x :: b =>
    -- The number in the first byte, or in the one after it, whatever it is.
    if x % 32 < 24 then some (x / 32, x % 32, b) else
      match readBe 1 0 b with
      | some (n, r) => some (x / 32, n, r)
      | none => none

-- RED: it takes 5 written as `0x05` and as `0x18 0x05`: one value, two forms. The real one
-- takes only the first.
theorem red_two_forms :
    looseHead [0x05] = looseHead [0x18, 0x05] ∧
      readHead [0x05] = some (0, 5, []) ∧ readHead [0x18, 0x05] = none := by
  -- Compute them.
  decide

end ViewItemCheck
