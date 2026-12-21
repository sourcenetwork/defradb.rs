/-!
# SyncQueryEncoding: tree entries and query IDs name one thing each

The story, in plain words. Every node that keeps a sync query's tree writes
one entry per matching document. The entry's value lists the document's
heads: a version byte, how many heads, then each head's bytes after its
length. The heads are sorted by their bytes and duplicates are removed, so
the same head set writes the same value whatever order it arrived in. Two
nodes compare trees by their roots, so two different head sets must never
write the same value, or the nodes would think the documents agree when they
do not.

A query's ID is a hash of its collection, its filter and the tree's format,
each written after its length, with the filter in a canonical form. If two
different queries wrote the same bytes before the hash, they would share an
ID and two nodes would compare trees of different queries.

What must never happen:
* two different head sets write the same leaf value (`leafValue_injective`),
  and the same head set always writes one value (`leafValue_mem_invariant`);
* two different (collection, filter) pairs write the same bytes for the ID
  hash (`idInput_injective`);
* two different filters, in canonical form, write the same bytes
  (`enc_injective`).

How it is modelled. A byte string is a list of naturals. A length is one
token in front of the bytes it counts: the code writes it as an unsigned
LEB128 varint, which is self-delimiting, so reading it back finds where the
counted bytes end exactly as reading one token does. A head list is canonical
when it is sorted by byte-list order and has no adjacent repeats, as Rust's
`sort_unstable` then `dedup` builds it. A JSON value is a tree of the kinds
the canonical form keeps apart; an object's entries are the list the code
writes, already sorted by key.

Rust anchors: `leaf_value`, `put_framed` in
`crates/database/db/src/sync_query/leaf.rs`; `QueryId::of`, `canonical` in
`crates/database/db/src/sync_query/id.rs`.
-/

namespace SyncQueryEncoding

-- A string of bytes: each byte is a natural number.
abbrev Bytes := List Nat

-- A field as the code frames it: its length, then its bytes.
def frame (xs : Bytes) : Bytes := xs.length :: xs

-- Several fields framed one after the other.
def frames : List Bytes → Bytes
  -- No field: no bytes.
  | [] => []
  -- The first field's frame, then the rest.
  | x :: xs => frame x ++ frames xs

-- Read one framed field off the front: its bytes and what follows them.
def readFrame : Bytes → Option (Bytes × Bytes)
  -- Nothing to read.
  | [] => none
  -- A length, then that many bytes, if there are enough.
  | n :: rest => if n ≤ rest.length then some (rest.take n, rest.drop n) else none

-- Reading a framed field gives back the field and exactly what followed it.
theorem readFrame_frame (xs r : Bytes) : readFrame (frame xs ++ r) = some (xs, r) := by
  -- The length is the field's, so the take and the drop split at its end.
  simp [frame, readFrame, List.take_left', List.drop_left']

-- Read `k` framed fields off the front.
def readFrames : Nat → Bytes → Option (List Bytes × Bytes)
  -- None left to read.
  | 0, r => some ([], r)
  -- One field, then the other `k`.
  | k + 1, r =>
    match readFrame r with
    -- The first field is not there.
    | none => none
    -- The first field, then the rest of them.
    | some (x, rest) =>
      match readFrames k rest with
      -- The others are not there.
      | none => none
      -- All of them, and what follows.
      | some (xs, out) => some (x :: xs, out)

-- Reading as many fields as were framed gives back every field and exactly
-- what followed them.
theorem readFrames_frames (xs : List Bytes) (r : Bytes) :
    readFrames xs.length (frames xs ++ r) = some (xs, r) := by
  -- One field at a time.
  induction xs with
  -- No field: nothing read, everything follows.
  | nil => simp [readFrames, frames]
  -- The first field reads back, then the others do.
  | cons x xs ih => simp [frames, readFrames, List.append_assoc, readFrame_frame, ih]

-- Two lists of the same number of fields that frame to the same bytes are
-- the same list.
theorem frames_injective (xs ys : List Bytes) (h : frames xs = frames ys)
    (hl : xs.length = ys.length) : xs = ys := by
  -- Both read back from the same bytes, so what they read is the same.
  have hx := readFrames_frames xs []
  have hy := readFrames_frames ys []
  rw [h, hl, hy] at hx
  -- The two readings are one, so the lists are.
  simp at hx
  exact hx.symm

-- A leaf value: the version byte, the number of heads, each head framed.
def leaf (heads : List Bytes) : Bytes := 1 :: heads.length :: frames heads

-- Promise: two head lists with the same leaf value are the same list.
theorem leaf_injective (a b : List Bytes) (h : leaf a = leaf b) : a = b := by
  -- The counts agree, then the framed heads do.
  simp [leaf] at h
  exact frames_injective a b h.2 h.1

-- A head is one composite CID, as its bytes.
abbrev Head := Bytes

-- Byte lists compare as Rust's `Vec<u8>` compares: lexicographically by byte.
def byteLe : Bytes → Bytes → Bool
  -- No byte comes before a nonempty list.
  | [], _ => true
  -- A nonempty list comes after the empty list.
  | _ :: _, [] => false
  -- Compare the first bytes, then the rest if they are equal.
  | a :: as, b :: bs =>
      if a < b then true
      else if b < a then false
      else byteLe as bs

-- Promise: every byte list is at most itself in byte order.
theorem byteLe_refl : ∀ (a : Bytes), byteLe a a = true
  -- The empty list is at most itself.
  | [] => by simp [byteLe]
  -- Equal first bytes leave the tails to compare.
  | a :: as => by have ih := byteLe_refl as; simp [byteLe, ih]

-- Promise: two byte lists each at most the other are equal.
theorem byteLe_antisymm : ∀ (a b : Bytes),
    byteLe a b = true → byteLe b a = true → a = b
  -- Two empty lists are equal.
  | [], [] => by intro _ _; rfl
  -- The empty list cannot be at most a nonempty list both ways.
  | [], _ :: _ => by intro _ h; simp [byteLe] at h
  -- A nonempty list cannot be at most the empty list both ways.
  | _ :: _, [] => by intro h _; simp [byteLe] at h
  -- Compare the first bytes, then the tails.
  | a :: as, b :: bs => by
      intro hab hba
      -- If the first byte of the left is smaller, the right cannot be at most the left.
      by_cases hlt : a < b
      · have nba : ¬ b < a := Nat.lt_asymm hlt
        have hfalse : byteLe (b :: bs) (a :: as) = false := by
          simp [byteLe, hlt, nba]
        rw [hfalse] at hba
        simp at hba
      · by_cases hgt : b < a
        -- If the first byte of the right is smaller, the left cannot be at most the right.
        · have hfalse : byteLe (a :: as) (b :: bs) = false := by
            simp [byteLe, hgt, hlt]
          rw [hfalse] at hab
          simp at hab
        -- Otherwise the first bytes are equal, so the tails decide.
        · have heq : a = b := Nat.le_antisymm (Nat.le_of_not_gt hgt) (Nat.le_of_not_gt hlt)
          subst heq
          have hab' : byteLe as bs = true := by simpa [byteLe] using hab
          have hba' : byteLe bs as = true := by simpa [byteLe] using hba
          rw [byteLe_antisymm as bs hab' hba']

-- Promise: byte-list order is transitive.
theorem byteLe_trans : ∀ (a b c : Bytes),
    byteLe a b = true → byteLe b c = true → byteLe a c = true
  -- The empty list is at most everything.
  | [], _, _ => by intro _ _; simp [byteLe]
  -- Nothing nonempty is at most the empty list.
  | _ :: _, [], _ => by intro h; simp [byteLe] at h
  -- Nothing is at most the empty list through a nonempty list.
  | _ :: _, _ :: _, [] => by intro _ h; simp [byteLe] at h
  -- Compare first bytes and fall through to the tails.
  | a :: as, b :: bs, c :: cs => by
      intro hab hbc
      by_cases ab : a < b
      -- The left first byte is smaller than the middle one.
      · by_cases bc : b < c
        -- The middle is smaller than the right, so the left is smaller than the right.
        · have ac : a < c := Nat.lt_trans ab bc
          simp [byteLe, ac]
        · by_cases cb : c < b
          -- The middle cannot be at most a smaller right first byte.
          · have hfalse : byteLe (b :: bs) (c :: cs) = false := by
              simp [byteLe, cb, bc]
            rw [hfalse] at hbc
            simp at hbc
          -- The middle first byte equals the right one.
          · have bceq : b = c := Nat.le_antisymm (Nat.le_of_not_gt cb) (Nat.le_of_not_gt bc)
            subst bceq
            simp [byteLe, ab]
      -- The left first byte is not smaller than the middle one.
      · by_cases ba : b < a
        -- The left cannot be at most a smaller middle first byte.
        · have hfalse : byteLe (a :: as) (b :: bs) = false := by
            simp [byteLe, ba, ab]
          rw [hfalse] at hab
          simp at hab
        -- The first bytes are equal, so compare the tails.
        · have abeq : a = b := Nat.le_antisymm (Nat.le_of_not_gt ba) (Nat.le_of_not_gt ab)
          subst abeq
          have hr : byteLe as bs = true := by simpa [byteLe] using hab
          have hbc' : byteLe (a :: bs) (c :: cs) = true := hbc
          by_cases bc : a < c
          · simp [byteLe, bc]
          · by_cases cb : c < a
            · have hfalse : byteLe (a :: bs) (c :: cs) = false := by
                simp [byteLe, cb, bc]
              rw [hfalse] at hbc'
              simp at hbc'
            · have aceq : a = c := Nat.le_antisymm (Nat.le_of_not_gt cb) (Nat.le_of_not_gt bc)
              subst aceq
              have hrc : byteLe bs cs = true := by simpa [byteLe] using hbc'
              have h := byteLe_trans as bs cs hr hrc
              simpa [byteLe] using h

-- Promise: byte-list order is total.
theorem byteLe_total : ∀ (a b : Bytes), (byteLe a b || byteLe b a) = true
  -- Both empty lists compare either way.
  | [], [] => by simp [byteLe]
  -- The empty list is at most a nonempty one.
  | [], _ :: _ => by simp [byteLe]
  -- A nonempty list is not at most the empty one, but the empty one is at most it.
  | _ :: _, [] => by simp [byteLe]
  -- Compare first bytes and fall through to the tails.
  | a :: as, b :: bs => by
      by_cases hlt : a < b
      · simp [byteLe, hlt]
      · by_cases hgt : b < a
        · simp [byteLe, hgt]
        · have heq : a = b := Nat.le_antisymm (Nat.le_of_not_gt hgt) (Nat.le_of_not_gt hlt)
          subst heq
          have h := byteLe_total as bs
          simp only [byteLe, Nat.lt_irrefl, if_false]
          simpa using h

-- The heads in byte order, as Rust's `sort_unstable` leaves them.
def sortHeads (heads : List Head) : List Head := heads.mergeSort byteLe

-- Remove duplicate adjacent heads from an already sorted list, as Rust's
-- `dedup` does after the sort.
def dedupSorted : List Head → List Head
  -- No heads.
  | [] => []
  -- One head has no duplicate.
  | [x] => [x]
  -- Drop the second of two equal adjacent heads, otherwise keep the first.
  | x :: y :: rest =>
      if x = y then dedupSorted (x :: rest)
      else x :: dedupSorted (y :: rest)

-- The canonical head list: sorted by bytes with duplicates removed.
def canonicalHeads (heads : List Head) : List Head :=
  dedupSorted (sortHeads heads)

-- Promise: deduplicating preserves exactly the heads in the list.
theorem mem_dedupSorted (x : Head) : ∀ (l : List Head),
    x ∈ dedupSorted l ↔ x ∈ l
  -- Nothing is in the empty list.
  | [] => by simp [dedupSorted]
  -- A one-head list keeps that head.
  | [a] => by simp [dedupSorted]
  -- Drop a repeated head or keep the first and compare the rest.
  | a :: b :: rest => by
    by_cases h : a = b
    -- The first two heads are equal, so one is enough.
    · subst b
      have ih := mem_dedupSorted x (a :: rest)
      have hstep : dedupSorted (a :: a :: rest) = dedupSorted (a :: rest) := by
        simp [dedupSorted]
      rw [hstep, ih]
      simp only [List.mem_cons]
      constructor
      · intro hx
        rcases hx with rfl | hx
        · exact Or.inl rfl
        · exact Or.inr (Or.inr hx)
      · intro hx
        rcases hx with rfl | hx
        · exact Or.inl rfl
        · rcases hx with rfl | hx
          · exact Or.inl rfl
          · exact Or.inr hx
    -- The first two heads differ, so keep the first and continue.
    · have ih := mem_dedupSorted x (b :: rest)
      have hstep : dedupSorted (a :: b :: rest) = a :: dedupSorted (b :: rest) := by
        simp [dedupSorted, h]
      rw [hstep]
      simp only [List.mem_cons]
      rw [ih]
      simp only [List.mem_cons]

-- Promise: sorting puts the heads in byte order.
theorem sortHeads_sorted (heads : List Head) :
    List.Pairwise (fun a b => byteLe a b = true) (sortHeads heads) := by
  -- Merge sort preserves order when the comparison is transitive and total.
  exact List.sorted_mergeSort byteLe_trans byteLe_total heads

-- Promise: deduplicating a sorted head list leaves it sorted.
theorem dedupSorted_sorted {l : List Head}
    (h : List.Pairwise (fun a b => byteLe a b = true) l) :
    List.Pairwise (fun a b => byteLe a b = true) (dedupSorted l) := by
  -- Walk the sorted heads one at a time.
  induction l with
  -- Nothing to sort.
  | nil => simp [dedupSorted]
  | cons a rest ih =>
    cases rest with
    -- A single head is sorted.
    | nil => simp [dedupSorted]
    | cons b tail =>
      have hrest : List.Pairwise (fun a b => byteLe a b = true) (b :: tail) :=
        (List.pairwise_cons.mp h).2
      have hle : ∀ z ∈ b :: tail, byteLe a z = true :=
        (List.pairwise_cons.mp h).1
      by_cases hab : a = b
      -- Equal adjacent heads collapse to the first one.
      · subst b
        have hstep : dedupSorted (a :: a :: tail) = dedupSorted (a :: tail) := by
          simp [dedupSorted]
        rw [hstep]
        exact ih hrest
      -- Different heads keep the first and recurse.
      · have hstep : dedupSorted (a :: b :: tail) = a :: dedupSorted (b :: tail) := by
          simp [dedupSorted, hab]
        rw [hstep]
        refine List.pairwise_cons.mpr ⟨?_, ih hrest⟩
        intro z hz
        exact hle z ((mem_dedupSorted z (b :: tail)).mp hz)

-- Promise: deduplicating a sorted head list removes every repeat.
theorem dedupSorted_nodup {l : List Head}
    (h : List.Pairwise (fun a b => byteLe a b = true) l) :
    (dedupSorted l).Nodup := by
  -- Walk the sorted heads one at a time.
  induction l with
  -- Nothing repeated.
  | nil => simp [dedupSorted]
  | cons a rest ih =>
    cases rest with
    -- A single head is duplicate-free.
    | nil => simp [dedupSorted, List.nodup_cons]
    | cons b tail =>
      have hrest : List.Pairwise (fun a b => byteLe a b = true) (b :: tail) :=
        (List.pairwise_cons.mp h).2
      have hle : ∀ z ∈ b :: tail, byteLe a z = true :=
        (List.pairwise_cons.mp h).1
      by_cases hab : a = b
      -- Equal adjacent heads collapse to the first one.
      · subst b
        have hstep : dedupSorted (a :: a :: tail) = dedupSorted (a :: tail) := by
          simp [dedupSorted]
        rw [hstep]
        exact ih hrest
      -- Different heads keep the first and recurse.
      · have hstep : dedupSorted (a :: b :: tail) = a :: dedupSorted (b :: tail) := by
          simp [dedupSorted, hab]
        rw [hstep]
        refine List.nodup_cons.mpr ⟨?_, ih hrest⟩
        intro hmem
        have hmem' : a ∈ b :: tail := (mem_dedupSorted a (b :: tail)).mp hmem
        rcases List.mem_cons.mp hmem' with rfl | htail
        · exact hab rfl
        · have hba : byteLe b a = true :=
            (List.pairwise_cons.mp hrest).1 a htail
          have hab' : byteLe a b = true :=
            hle b (List.mem_cons.mpr (Or.inl rfl))
          exact hab (byteLe_antisymm a b hab' hba)

-- Promise: two sorted duplicate-free head lists with the same heads are equal.
theorem eq_of_sorted_nodup_mem {l₁ l₂ : List Head}
    (s₁ : List.Pairwise (fun a b => byteLe a b = true) l₁)
    (s₂ : List.Pairwise (fun a b => byteLe a b = true) l₂)
    (n₁ : l₁.Nodup) (n₂ : l₂.Nodup)
    (mem : ∀ x : Head, x ∈ l₁ ↔ x ∈ l₂) : l₁ = l₂ := by
  -- Compare the heads from the front, one at a time.
  induction l₁ generalizing l₂ with
  -- The left list is empty, so the right must be empty too.
  | nil =>
    cases l₂ with
    | nil => rfl
    | cons b bs =>
      have hb : b ∈ ([] : List Head) := (mem b).mpr (List.mem_cons.mpr (Or.inl rfl))
      simp at hb
  -- The left list starts with `a`.
  | cons a as ih =>
    cases l₂ with
    -- The right list is empty, so the left cannot hold `a`.
    | nil =>
      have ha : a ∈ ([] : List Head) := (mem a).mp (List.mem_cons.mpr (Or.inl rfl))
      simp at ha
    -- Both lists start with one head; those heads must be equal.
    | cons b bs =>
      have ha₂ : a ∈ b :: bs := (mem a).mp (List.mem_cons.mpr (Or.inl rfl))
      have hb₁ : b ∈ a :: as := (mem b).mpr (List.mem_cons.mpr (Or.inl rfl))
      have hab : a = b := by
        rcases List.mem_cons.mp ha₂ with h | hbs
        · exact h
        · rcases List.mem_cons.mp hb₁ with h' | has
          · exact h'.symm
          · have hba : byteLe b a = true := (List.pairwise_cons.mp s₂).1 a hbs
            have hab' : byteLe a b = true := (List.pairwise_cons.mp s₁).1 b has
            exact byteLe_antisymm a b hab' hba
      subst b
      have s₁' : List.Pairwise (fun a b => byteLe a b = true) as := (List.pairwise_cons.mp s₁).2
      have s₂' : List.Pairwise (fun a b => byteLe a b = true) bs := (List.pairwise_cons.mp s₂).2
      have n₁' : as.Nodup := (List.nodup_cons.mp n₁).2
      have n₂' : bs.Nodup := (List.nodup_cons.mp n₂).2
      have mem' : ∀ x : Head, x ∈ as ↔ x ∈ bs := by
        intro x
        have h := mem x
        simp only [List.mem_cons] at h
        constructor
        · intro hx
          rcases h.mp (Or.inr hx) with hxeq | hxbs
          · exfalso
            exact (List.nodup_cons.mp n₁).1 (hxeq ▸ hx)
          · exact hxbs
        · intro hx
          rcases h.mpr (Or.inr hx) with hxeq | hxas
          · exfalso
            exact (List.nodup_cons.mp n₂).1 (hxeq ▸ hx)
          · exact hxas
      rw [ih s₁' s₂' n₁' n₂' mem']

-- Promise: the same heads in any order or with repeats give one canonical list.
theorem canonicalHeads_perm_invariant (a b : List Head) (h : a.Perm b) :
    canonicalHeads a = canonicalHeads b := by
  -- Sorting both lists gives permutations of each other.
  have hp : (sortHeads a).Perm (sortHeads b) :=
    (List.mergeSort_perm a byteLe).trans (h.trans (List.mergeSort_perm b byteLe).symm)
  -- Deduplicating leaves sorted, duplicate-free lists with the same heads.
  refine eq_of_sorted_nodup_mem
    (dedupSorted_sorted (sortHeads_sorted a))
    (dedupSorted_sorted (sortHeads_sorted b))
    (dedupSorted_nodup (sortHeads_sorted a))
    (dedupSorted_nodup (sortHeads_sorted b)) ?_
  intro x
  unfold canonicalHeads
  rw [mem_dedupSorted, mem_dedupSorted]
  unfold sortHeads
  rw [List.mem_mergeSort, List.mem_mergeSort]
  exact h.mem_iff

-- Promise: the same head set, whatever its order or repeats, gives one
-- canonical head list.
theorem canonicalHeads_mem_invariant (a b : List Head)
    (h : ∀ x : Head, x ∈ a ↔ x ∈ b) : canonicalHeads a = canonicalHeads b := by
  -- Sorting both lists leaves the same heads, so the canonical lists agree.
  refine eq_of_sorted_nodup_mem
    (dedupSorted_sorted (sortHeads_sorted a))
    (dedupSorted_sorted (sortHeads_sorted b))
    (dedupSorted_nodup (sortHeads_sorted a))
    (dedupSorted_nodup (sortHeads_sorted b)) ?_
  intro x
  unfold canonicalHeads
  rw [mem_dedupSorted, mem_dedupSorted]
  unfold sortHeads
  rw [List.mem_mergeSort, List.mem_mergeSort]
  exact h x

-- Promise: a canonical head list is sorted.
theorem canonicalHeads_sorted (heads : List Head) :
    List.Pairwise (fun a b => byteLe a b = true) (canonicalHeads heads) :=
  -- Sorting then deduplicating keeps the order.
  dedupSorted_sorted (sortHeads_sorted heads)

-- Promise: a canonical head list has no repeats.
theorem canonicalHeads_nodup (heads : List Head) :
    (canonicalHeads heads).Nodup :=
  -- Sorting makes repeats adjacent, then deduplicating removes them.
  dedupSorted_nodup (sortHeads_sorted heads)

-- The leaf value Rust writes: canonical heads, then the version, count and
-- framed heads.
def leafValue (heads : List Head) : Bytes := leaf (canonicalHeads heads)

-- Promise: the same head set writes one leaf value.
theorem leafValue_mem_invariant (a b : List Head)
    (h : ∀ x : Head, x ∈ a ↔ x ∈ b) : leafValue a = leafValue b := by
  -- Both head sets canonicalize to the same list.
  unfold leafValue
  rw [canonicalHeads_mem_invariant a b h]

-- Promise: two head sets with the same leaf value canonicalize to the same list.
theorem leafValue_injective (a b : List Head)
    (h : leafValue a = leafValue b) : canonicalHeads a = canonicalHeads b := by
  -- Reading the version, count and framed heads gives back equal lists.
  unfold leafValue at h
  exact leaf_injective (canonicalHeads a) (canonicalHeads b) h

-- The bytes the query ID hashes: the domain, the collection, the canonical
-- filter, the leaf version and the two chunk limits, each framed.
def idInput (domain coll filter version target maxChunk : Bytes) : Bytes :=
  frames [domain, coll, filter, version, target, maxChunk]

-- Promise: with the format fixed, two (collection, filter) pairs that give
-- the same bytes are the same pair.
theorem idInput_injective (d v t m c c' f f' : Bytes)
    (h : idInput d c f v t m = idInput d c' f' v t m) : c = c' ∧ f = f' := by
  -- Six fields each side, framed to the same bytes, so field by field equal.
  have := frames_injective _ _ h rfl
  simp at this
  exact this

-- A JSON value as the canonical form keeps the kinds apart. A number is
-- already normalised: a signed integer (zigzagged to a natural), a natural
-- above the signed range, or a float's bits.
inductive Value where
  -- `null`.
  | null
  -- `true` or `false`.
  | bool (b : Bool)
  -- An integer, as its zigzag natural.
  | int (z : Nat)
  -- An integer above the signed range.
  | uint (n : Nat)
  -- A float that is not an integer, as its bits.
  | float (bits : Nat)
  -- A string, as its bytes.
  | str (s : Bytes)
  -- An array of values.
  | arr (items : List Value)
  -- An object: its entries, sorted by key.
  | obj (entries : List (Bytes × Value))

mutual
  -- The canonical bytes of a value: a tag, then its contents.
  def enc : Value → Bytes
    -- Tag 0.
    | .null => [0]
    -- Tags 1 and 2.
    | .bool b => [if b then 2 else 1]
    -- Tag 3, then the zigzag natural.
    | .int z => [3, z]
    -- Tag 4, then the natural.
    | .uint n => [4, n]
    -- Tag 5, then the bits.
    | .float b => [5, b]
    -- Tag 6, then the framed bytes.
    | .str s => 6 :: frame s
    -- Tag 7, the count, then each item.
    | .arr items => 7 :: items.length :: encList items
    -- Tag 8, the count, then each framed key and its value.
    | .obj entries => 8 :: entries.length :: encEntries entries

  -- Each item, one after the other.
  def encList : List Value → Bytes
    -- No item.
    | [] => []
    -- The first item, then the rest.
    | v :: vs => enc v ++ encList vs

  -- Each entry: its framed key, its value, one after the other.
  def encEntries : List (Bytes × Value) → Bytes
    -- No entry.
    | [] => []
    -- The first entry, then the rest.
    | (k, v) :: es => frame k ++ enc v ++ encEntries es
end

mutual
  -- Read one value off the front with `f` steps of fuel: each value and
  -- each list item read takes one.
  def dec : Nat → Bytes → Option (Value × Bytes)
    -- No fuel left.
    | 0, _ => none
    -- No tag to read.
    | _ + 1, [] => none
    -- The tag says which kind follows.
    | f + 1, t :: r =>
      -- Tags 0, 1 and 2 carry nothing more.
      if t = 0 then some (.null, r)
      else if t = 1 then some (.bool false, r)
      else if t = 2 then some (.bool true, r)
      -- Tags 3, 4 and 5 carry one number.
      else if t = 3 then (match r with | z :: r => some (.int z, r) | [] => none)
      else if t = 4 then (match r with | n :: r => some (.uint n, r) | [] => none)
      else if t = 5 then (match r with | b :: r => some (.float b, r) | [] => none)
      -- Tag 6 carries framed bytes.
      else if t = 6 then (readFrame r).map fun (s, r) => (.str s, r)
      -- Tag 7 carries a count, then that many values.
      else if t = 7 then
        (match r with
          | n :: r => (decList f n r).map fun (vs, r) => (.arr vs, r)
          | [] => none)
      -- Tag 8 carries a count, then that many entries.
      else if t = 8 then
        (match r with
          | n :: r => (decEntries f n r).map fun (es, r) => (.obj es, r)
          | [] => none)
      -- Any other tag is not a value.
      else none

  -- Read `n` values off the front.
  def decList : Nat → Nat → Bytes → Option (List Value × Bytes)
    -- None left to read.
    | _, 0, r => some ([], r)
    -- No fuel left.
    | 0, _ + 1, _ => none
    -- One value, then the other `n`.
    | f + 1, n + 1, r =>
      match dec f r with
      | none => none
      | some (v, r) => (decList f n r).map fun (vs, r) => (v :: vs, r)

  -- Read `n` entries off the front: each a framed key, then its value.
  def decEntries : Nat → Nat → Bytes → Option (List (Bytes × Value) × Bytes)
    -- None left to read.
    | _, 0, r => some ([], r)
    -- No fuel left.
    | 0, _ + 1, _ => none
    -- One entry, then the other `n`.
    | f + 1, n + 1, r =>
      match readFrame r with
      | none => none
      | some (k, r) =>
        match dec f r with
        | none => none
        | some (v, r) => (decEntries f n r).map fun (es, r) => ((k, v) :: es, r)
end

mutual
  -- The fuel `dec` needs to read a value back.
  def need : Value → Nat
    -- A container: one for itself, then what its items need.
    | .arr items => needList items + 1
    | .obj entries => needEntries entries + 1
    -- Anything else: one.
    | _ => 1

  -- The fuel `decList` needs: one per item, beyond what the item needs.
  def needList : List Value → Nat
    | [] => 0
    | v :: vs => max (need v) (needList vs) + 1

  -- The fuel `decEntries` needs: one per entry, beyond what its value needs.
  def needEntries : List (Bytes × Value) → Nat
    | [] => 0
    | (_, v) :: es => max (need v) (needEntries es) + 1
end

-- A value never needs zero fuel.
theorem need_pos (v : Value) : 0 < need v := by
  cases v <;> simp [need]

mutual
  -- Reading a value's bytes, with enough fuel, gives back the value and
  -- exactly what followed it.
  theorem dec_enc : ∀ (v : Value) (f : Nat) (r : Bytes), need v ≤ f →
      dec f (enc v ++ r) = some (v, r)
    | v, 0, _, h => absurd h (by have := need_pos v; omega)
    | .null, f + 1, r, _ => by simp [enc, dec]
    | .bool b, f + 1, r, _ => by cases b <;> simp [enc, dec]
    | .int z, f + 1, r, _ => by simp [enc, dec]
    | .uint n, f + 1, r, _ => by simp [enc, dec]
    | .float b, f + 1, r, _ => by simp [enc, dec]
    | .str s, f + 1, r, _ => by simp [enc, dec, readFrame_frame]
    | .arr items, f + 1, r, h => by
      have h' : needList items ≤ f := by simp [need] at h; omega
      simp [enc, dec, List.append_assoc, decList_encList items f r h']
    | .obj entries, f + 1, r, h => by
      have h' : needEntries entries ≤ f := by simp [need] at h; omega
      simp [enc, dec, List.append_assoc, decEntries_encEntries entries f r h']

  -- Reading a list of values back, with enough fuel, gives every value.
  theorem decList_encList : ∀ (vs : List Value) (f : Nat) (r : Bytes), needList vs ≤ f →
      decList f vs.length (encList vs ++ r) = some (vs, r)
    | [], f, r, _ => by simp [encList, decList]
    | _ :: _, 0, _, h => by simp [needList] at h
    | v :: vs, f + 1, r, h => by
      have hv : need v ≤ f := by simp [needList] at h; omega
      have hs : needList vs ≤ f := by simp [needList] at h; omega
      simp [encList, decList, List.append_assoc, dec_enc v f _ hv, decList_encList vs f r hs]

  -- Reading a list of entries back, with enough fuel, gives every entry.
  theorem decEntries_encEntries : ∀ (es : List (Bytes × Value)) (f : Nat) (r : Bytes),
      needEntries es ≤ f → decEntries f es.length (encEntries es ++ r) = some (es, r)
    | [], f, r, _ => by simp [encEntries, decEntries]
    | _ :: _, 0, _, h => by simp [needEntries] at h
    | (k, v) :: es, f + 1, r, h => by
      have hv : need v ≤ f := by simp [needEntries] at h; omega
      have hs : needEntries es ≤ f := by simp [needEntries] at h; omega
      simp [encEntries, decEntries, List.append_assoc, readFrame_frame, dec_enc v f _ hv,
        decEntries_encEntries es f r hs]
end

-- Promise: two values with the same canonical bytes are the same value.
theorem enc_injective (a b : Value) (h : enc a = enc b) : a = b := by
  -- Read both back with fuel enough for either: the readings agree.
  have ha := dec_enc a (max (need a) (need b)) [] (Nat.le_max_left _ _)
  have hb := dec_enc b (max (need a) (need b)) [] (Nat.le_max_right _ _)
  rw [h, hb] at ha
  simp at ha
  exact ha.symm

end SyncQueryEncoding
