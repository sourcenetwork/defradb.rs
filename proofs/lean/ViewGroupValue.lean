import ViewBytes
import ViewUvarint
import ViewGroupingId

/-
# ViewGroupValue: one `groupBy` value as bytes, when it is an array, a JSON document or a blob

The story, in plain words. A `groupBy` view puts documents with the same values in one group,
and names the group by a hash of the values' bytes (`ViewGroupingId.lean`). A number or a
string already has bytes, the ones a secondary index writes. An array field, a JSON field and
a blob need more, because an index never writes one whole:

| Value | Bytes |
| an array | `0x11`, the number of elements, then each element |
| a JSON object | `0x12`, the number of entries, then each key and value, sorted by key |
| a JSON array | as an array, its elements being JSON values |
| a JSON number | a whole number in `i64`'s range as an integer, any other as a 64-bit float |
| a blob | the bytes its hex text stands for, written as bytes |
| a blob field's text that is not hex | `0x13`, then the text written as bytes |
| anything else | as a secondary index writes it, ascending |

What can go wrong: two different values with the same bytes, so two groups share one ID; or
one value with two rows of bytes, so one group's documents are split over two IDs. What is
proved here:
- an array or a JSON value reads back, in its standard form, whatever follows it
  (`read_write`), and a value and its standard form are written alike (`write_norm`). Those are
  the two things `ViewGroupingId.lean` needs of a `groupBy` value, so its theorem holds for
  arrays and JSON (`array_json_groupingId_eq_iff`);
- the order a JSON object's keys are written in makes no difference (`sortEntries_perm_eq`);
- `1` and `1.0` are one JSON number, and two different integers in `i64`'s range never are
  (`green_one_number`, `green_integers_differ`);
- two stored forms of a blob are written alike exactly when they stand for the same blob
  (`writeBlob_eq_iff`).

The bytes of a scalar are a parameter, and what is needed of them is a hypothesis: told the
field's kind, a scalar reads back in its standard form, its standard form is written alike, and
it never starts with one of the two new markers. The index encoding's markers are 0x00 to 0x10
and 0x80 to 0xff (`crates/engine/storage/src/encoding/mod.rs`), so `0x11`, `0x12` and `0x13`
are free. A JSON object is modelled with its entries already sorted.

These bytes are hashed and never stored, so nothing sorts by them: an array needs no
order-preserving form, and a count is enough to say where it ends.

Rust this stands for:
- planned: the group value encoder beside `crates/engine/storage/src/field_value.rs`
  `encode_field_value`, which refuses arrays and whole JSON values today, used by the `groupBy`
  node (`crates/engine/query/src/plan/groupby/node.rs` `generate_key`, #4019) and by
  `db::view::grouping` (planned, #3647);
- `crates/engine/storage/src/encoding/` `encode_uvarint_ascending`: the counts (`uvar`);
- `crates/building-blocks/document/src/encoding.rs` `decode_hex_blob`: `unhex` here.

The RED witnesses show each part is needed: without counts two different lists of arrays
collide, the text key the `groupBy` node builds today joins `["a,b"]` and `["a", "b"]`, and a
blob written as it is stored has two rows of bytes.
-/
namespace ViewGroupValue

open ViewBytes ViewUvarint

-- The marker an array starts with.
def arrMark : Nat := 0x11

-- The marker a JSON object starts with.
def objMark : Nat := 0x12

-- The marker a blob field's text starts with when it is not hex.
def textMark : Nat := 0x13

-- A `groupBy` value: a scalar, an array or a JSON object, nested as deep as JSON goes.
inductive Val (S : Type) where
  -- A number, a string, a boolean, a time, bytes or null.
  | scalar (s : S)
  -- An array field's value, or a JSON array.
  | arr (xs : List (Val S))
  -- A JSON object, its entries in key order.
  | obj (fs : List (Bytes × Val S))

-- Read `n` pieces, one after another.
def readN {α : Type} (rd : Bytes → Option (α × Bytes)) : Nat → Bytes → Option (List α × Bytes)
  -- None left to read: everything that remains follows the list.
  | 0, b => some ([], b)
  -- Read one, then the others.
  | n + 1, b =>
    match rd b with
    -- One piece read: put it in front of the others.
    | some (x, r) => (readN rd n r).map fun p => (x :: p.1, p.2)
    -- It cannot be read.
    | none => none

-- The mutual theorems below share their hypotheses; the linter sees each use only once.
set_option linter.unusedSectionVars false

section
-- The scalars, their kinds, and the bytes a secondary index writes for a scalar.
variable {Kind S : Type} (encS : S → Bytes) (readS : Kind → Bytes → Option (S × Bytes))

-- A JSON key's bytes: a string, escaped and terminated, as the index writes one.
variable (encK : Bytes → Bytes) (readK : Bytes → Option (Bytes × Bytes))

mutual
-- The bytes of a value.
def write : Val S → Bytes
  -- A scalar: the index's bytes.
  | .scalar s => encS s
  -- An array: its marker, its count, its elements.
  | .arr xs => arrMark :: (uvar xs.length ++ writeVals xs)
  -- An object: its marker, its count, its entries.
  | .obj fs => objMark :: (uvar fs.length ++ writeEntries fs)

-- The elements, one after another.
def writeVals : List (Val S) → Bytes
  -- No elements: no bytes.
  | [] => []
  -- One element, then the others.
  | v :: vs => write v ++ writeVals vs

-- The entries, one after another, each its key and then its value.
def writeEntries : List (Bytes × Val S) → Bytes
  -- No entries: no bytes.
  | [] => []
  -- One entry, then the others.
  | (k, v) :: fs => (encK k ++ write v) ++ writeEntries fs
end

-- Read one entry of an object, given how to read a value.
def readEntry (rd : Bytes → Option (Val S × Bytes)) (b : Bytes) :
    Option ((Bytes × Val S) × Bytes) :=
  -- The key first.
  match readK b with
  -- Then the value.
  | some (k, r) => (rd r).map fun p => ((k, p.1), p.2)
  -- No key: not an entry.
  | none => none

-- Read a value of a field of kind `k`; `fuel` bounds how deep arrays and objects nest.
def read (k : Kind) : Nat → Bytes → Option (Val S × Bytes)
  -- Nested deeper than allowed: give up.
  | 0, _ => none
  -- No bytes: no value.
  | _ + 1, [] => none
  -- The first byte says what it is.
  | fuel + 1, b :: r =>
    -- An array: its count, then that many values.
    if b = arrMark then
      match readUvar r with
      | some (n, r') => (readN (read k fuel) n r').map fun p => (.arr p.1, p.2)
      | none => none
    -- An object: its count, then that many entries.
    else if b = objMark then
      match readUvar r with
      | some (n, r') => (readN (readEntry readK (read k fuel)) n r').map fun p => (.obj p.1, p.2)
      | none => none
    -- Anything else: a scalar of the field's kind.
    else (readS k (b :: r)).map fun p => (.scalar p.1, p.2)

-- Which scalars each kind has, and each scalar's standard form.
variable (okS : Kind → S → Prop) (normS : S → S)

mutual
-- A value's standard form: every scalar in it in its own.
def norm : Val S → Val S
  -- A scalar's standard form.
  | .scalar s => .scalar (normS s)
  -- Each element's.
  | .arr xs => .arr (normVals xs)
  -- Each entry's value's.
  | .obj fs => .obj (normEntries fs)

-- Each element's standard form.
def normVals : List (Val S) → List (Val S)
  -- No elements.
  | [] => []
  -- One, then the others.
  | v :: vs => norm v :: normVals vs

-- Each entry's standard form: the key as it is.
def normEntries : List (Bytes × Val S) → List (Bytes × Val S)
  -- No entries.
  | [] => []
  -- One, then the others.
  | (k, v) :: fs => (k, norm v) :: normEntries fs
end

mutual
-- Whether every scalar in a value is one the field's kind has.
def Ok (k : Kind) : Val S → Prop
  -- A scalar of the kind.
  | .scalar s => okS k s
  -- Every element.
  | .arr xs => OkVals k xs
  -- Every entry's value.
  | .obj fs => OkEntries k fs

-- The same for elements.
def OkVals (k : Kind) : List (Val S) → Prop
  -- Nothing to ask.
  | [] => True
  -- One, and the others.
  | v :: vs => Ok k v ∧ OkVals k vs

-- The same for entries.
def OkEntries (k : Kind) : List (Bytes × Val S) → Prop
  -- Nothing to ask.
  | [] => True
  -- One, and the others.
  | (_, v) :: fs => Ok k v ∧ OkEntries k fs
end

mutual
-- How deep a value nests: what the reader's fuel must cover.
def depth : Val S → Nat
  -- A scalar is one level.
  | .scalar _ => 1
  -- An array is one more than its deepest element.
  | .arr xs => depthVals xs + 1
  -- An object is one more than its deepest value.
  | .obj fs => depthEntries fs + 1

-- The deepest element.
def depthVals : List (Val S) → Nat
  -- None.
  | [] => 0
  -- The deeper of the first and the others.
  | v :: vs => max (depth v) (depthVals vs)

-- The deepest value among entries.
def depthEntries : List (Bytes × Val S) → Nat
  -- None.
  | [] => 0
  -- The deeper of the first and the others.
  | (_, v) :: fs => max (depth v) (depthEntries fs)
end

-- What a scalar's bytes must give, first: told the kind, it reads back in its standard form,
-- whatever follows it.
variable (hS : ∀ k s rest, okS k s → readS k (encS s ++ rest) = some (normS s, rest))

-- Second: a scalar and its standard form are written alike.
variable (hnS : ∀ k s, okS k s → encS (normS s) = encS s)

-- Third: a scalar has a first byte, and it is neither new marker.
variable (hm : ∀ k s, okS k s → ∃ b t, encS s = b :: t ∧ b ≠ arrMark ∧ b ≠ objMark)

-- A JSON key reads back, whatever follows it.
variable (hK : Reads encK readK)

include hS hm hK in
mutual
-- A value reads back in its standard form, whatever follows it.
theorem read_write (k : Kind) : ∀ (v : Val S) (fuel : Nat) (rest : Bytes), Ok okS k v →
    depth v ≤ fuel → read readS readK k fuel (write encS encK v ++ rest) = some (norm normS v, rest)
  -- No fuel covers no value.
  | v, 0, _, _, hd => by cases v <;> simp [depth] at hd
  -- A scalar: its first byte is no marker, so it is read as a scalar.
  | .scalar s, fuel + 1, rest, ok, _ => by
    -- Its first byte.
    obtain ⟨b, t, e, h1, h2⟩ := hm k s ok
    -- Its own reading.
    have h := hS k s rest ok
    -- Written with that first byte in front.
    rw [e, List.cons_append] at h
    -- The reader takes the last branch.
    simp [write, read, norm, e, h1, h2, h]
  -- An array: the marker, the count, then the elements.
  | .arr xs, fuel + 1, rest, ok, hd => by
    -- The elements read back.
    have h := readN_writeVals k xs fuel rest ok (by simpa [depth] using hd)
    -- The count reads back and says how many.
    simp [write, read, norm, List.append_assoc, readUvar_append, h]
  -- An object: the other marker, the count, then the entries.
  | .obj fs, fuel + 1, rest, ok, hd => by
    -- The entries read back.
    have h := readN_writeEntries k fs fuel rest ok (by simpa [depth] using hd)
    -- The two markers differ.
    have hne : objMark ≠ arrMark := by decide
    -- The count reads back and says how many.
    simp [write, read, norm, List.append_assoc, readUvar_append, h, hne]

-- The elements read back, given their count.
theorem readN_writeVals (k : Kind) : ∀ (vs : List (Val S)) (fuel : Nat) (rest : Bytes),
    OkVals okS k vs → depthVals vs ≤ fuel →
    readN (read readS readK k fuel) vs.length (writeVals encS encK vs ++ rest)
      = some (normVals normS vs, rest)
  -- No elements: nothing is read.
  | [], _, _, _, _ => by simp [writeVals, readN, normVals]
  -- The first element, then the others.
  | v :: vs, fuel, rest, ok, hd => by
    -- The fuel covers both.
    have hd' := Nat.max_le.mp (by simpa [depthVals] using hd)
    -- The first reads back with the others after it.
    have h1 := read_write k v fuel (writeVals encS encK vs ++ rest) ok.1 hd'.1
    -- And the others read back.
    have h2 := readN_writeVals k vs fuel rest ok.2 hd'.2
    -- Together.
    simp [writeVals, readN, normVals, List.append_assoc, h1, h2]

-- The entries read back, given their count.
theorem readN_writeEntries (k : Kind) : ∀ (fs : List (Bytes × Val S)) (fuel : Nat) (rest : Bytes),
    OkEntries okS k fs → depthEntries fs ≤ fuel →
    readN (readEntry readK (read readS readK k fuel)) fs.length (writeEntries encS encK fs ++ rest)
      = some (normEntries normS fs, rest)
  -- No entries: nothing is read.
  | [], _, _, _, _ => by simp [writeEntries, readN, normEntries]
  -- The first entry, then the others.
  | (key, v) :: fs, fuel, rest, ok, hd => by
    -- The fuel covers both.
    have hd' := Nat.max_le.mp (by simpa [depthEntries] using hd)
    -- The key reads back with its value and the others after it.
    have h0 := hK key (write encS encK v ++ (writeEntries encS encK fs ++ rest))
    -- The value reads back with the others after it.
    have h1 := read_write k v fuel (writeEntries encS encK fs ++ rest) ok.1 hd'.1
    -- And the others read back.
    have h2 := readN_writeEntries k fs fuel rest ok.2 hd'.2
    -- Together.
    simp [writeEntries, readN, readEntry, normEntries, List.append_assoc, h0, h1, h2]
end

include hm in
mutual
-- A value has at least as many bytes as it has levels, so a reader whose fuel is the number of
-- bytes never runs out.
theorem depth_le_length (k : Kind) : ∀ (v : Val S), Ok okS k v →
    depth v ≤ (write encS encK v).length
  -- A scalar has a first byte.
  | .scalar s, ok => by
    obtain ⟨b, t, e, _, _⟩ := hm k s ok
    simp [depth, write, e]
  -- An array has its marker and its elements' bytes.
  | .arr xs, ok => by
    have h := depthVals_le_length k xs ok
    simp [depth, write]; omega
  -- An object has its marker and its entries' bytes.
  | .obj fs, ok => by
    have h := depthEntries_le_length k fs ok
    simp [depth, write]; omega

-- The same for elements.
theorem depthVals_le_length (k : Kind) : ∀ (vs : List (Val S)), OkVals okS k vs →
    depthVals vs ≤ (writeVals encS encK vs).length
  -- None.
  | [], _ => by simp [depthVals]
  -- The first, then the others.
  | v :: vs, ok => by
    have h1 := depth_le_length k v ok.1
    have h2 := depthVals_le_length k vs ok.2
    simp [depthVals, writeVals]; omega

-- The same for entries.
theorem depthEntries_le_length (k : Kind) : ∀ (fs : List (Bytes × Val S)), OkEntries okS k fs →
    depthEntries fs ≤ (writeEntries encS encK fs).length
  -- None.
  | [], _ => by simp [depthEntries]
  -- The first, then the others.
  | (key, v) :: fs, ok => by
    have h1 := depth_le_length k v ok.1
    have h2 := depthEntries_le_length k fs ok.2
    simp [depthEntries, writeEntries]; omega
end

-- Standard forms keep the number of elements.
theorem normVals_length : ∀ (vs : List (Val S)), (normVals normS vs).length = vs.length
  -- None.
  | [] => rfl
  -- One more on each side.
  | _ :: vs => by simp [normVals, normVals_length vs]

-- Standard forms keep the number of entries.
theorem normEntries_length : ∀ (fs : List (Bytes × Val S)),
    (normEntries normS fs).length = fs.length
  -- None.
  | [] => rfl
  -- One more on each side.
  | (_, _) :: fs => by simp [normEntries, normEntries_length fs]

include hnS in
mutual
-- A value and its standard form are written alike.
theorem write_norm (k : Kind) : ∀ (v : Val S), Ok okS k v →
    write encS encK (norm normS v) = write encS encK v
  -- A scalar is.
  | .scalar s, ok => by simp [norm, write, hnS k s ok]
  -- The count and the elements are.
  | .arr xs, ok => by simp [norm, write, normVals_length, writeVals_norm k xs ok]
  -- The count and the entries are.
  | .obj fs, ok => by simp [norm, write, normEntries_length, writeEntries_norm k fs ok]

-- The same for elements.
theorem writeVals_norm (k : Kind) : ∀ (vs : List (Val S)), OkVals okS k vs →
    writeVals encS encK (normVals normS vs) = writeVals encS encK vs
  -- None.
  | [], _ => rfl
  -- The first, then the others.
  | v :: vs, ok => by simp [normVals, writeVals, write_norm k v ok.1, writeVals_norm k vs ok.2]

-- The same for entries.
theorem writeEntries_norm (k : Kind) : ∀ (fs : List (Bytes × Val S)), OkEntries okS k fs →
    writeEntries encS encK (normEntries normS fs) = writeEntries encS encK fs
  -- None.
  | [], _ => rfl
  -- The first, then the others.
  | (key, v) :: fs, ok => by
    simp [normEntries, writeEntries, write_norm k v ok.1, writeEntries_norm k fs ok.2]
end

-- The reader as the code has it: as much fuel as there are bytes.
def readValue (k : Kind) (b : Bytes) : Option (Val S × Bytes) := read readS readK k b.length b

include hS hnS hm hK in
-- The grouping ID theorem holds for arrays and JSON: with a hash that has no collisions, two
-- well-formed groups share a grouping ID exactly when their values are the same after `norm`.
theorem array_json_groupingId_eq_iff (sha : Bytes → Fixed 32)
    (hsha : ∀ x y, sha x = sha y → x = y) (kinds : List Kind)
    {a b : ViewGroupingId.GroupKey (Val S)}
    (wa : ViewGroupingId.WellFormed kinds (Ok okS) a)
    (wb : ViewGroupingId.WellFormed kinds (Ok okS) b) :
    ViewGroupingId.groupingId (write encS encK) sha a
        = ViewGroupingId.groupingId (write encS encK) sha b ↔
      ViewGroupingId.normKey (norm normS) a = ViewGroupingId.normKey (norm normS) b := by
  -- The two premises are the two facts above.
  refine ViewGroupingId.groupingId_eq_iff (write encS encK) (readValue readS readK) sha kinds
    (Ok okS) (norm normS) ?_ ?_ hsha wa wb
  -- Reading back: the bytes are fuel enough.
  · intro k v rest ok
    -- The value's own bytes already are.
    have hd := depth_le_length encS encK okS hm k v ok
    -- And those that follow only add.
    exact read_write encS readS encK readK okS normS hS hm hK k v _ rest ok (by simp; omega)
  -- Written alike.
  · exact fun k v ok => write_norm encS encK okS normS hnS k v ok

end

/-! ## A JSON object's key order -/

-- An object's entries in key order, by the keys' bytes.
def sortEntries {β : Type} (fs : List (Bytes × β)) : List (Bytes × β) :=
  -- The library's merge sort, comparing keys.
  fs.mergeSort fun a b => lexLe a.1 b.1

-- Where no two entries share a key, two entries with one key are one entry.
theorem one_entry_per_key {β : Type} : ∀ (fs : List (Bytes × β)),
    fs.Pairwise (fun a b => a.1 ≠ b.1) → ∀ a ∈ fs, ∀ b ∈ fs, a.1 = b.1 → a = b
  -- No entries.
  | [], _, a, ha, _, _, _ => by simp at ha
  -- A first entry and the others.
  | x :: fs, hd, a, ha, b, hb, e => by
    -- The first differs from each other one, and those differ among themselves.
    have ⟨h1, h2⟩ := List.pairwise_cons.mp hd
    -- Where each of the two is.
    rcases List.mem_cons.mp ha with ra | ra <;> rcases List.mem_cons.mp hb with rb | rb
    -- Both are the first.
    · rw [ra, rb]
    -- One is the first and the other is not: their keys differ.
    · exact absurd (ra ▸ e) (h1 b rb)
    -- The other way round.
    · exact absurd (rb ▸ e).symm (h1 a ra)
    -- Neither is the first.
    · exact one_entry_per_key fs h2 a ra b rb e

-- Two lists of the same entries, in any two orders, sort to one list: whatever order the keys
-- of a JSON object were written in, its bytes are the same. A JSON object has no key twice.
theorem sortEntries_perm_eq {β : Type} {fs gs : List (Bytes × β)} (h : fs.Perm gs)
    (hd : fs.Pairwise fun a b => a.1 ≠ b.1) : sortEntries fs = sortEntries gs := by
  -- Both sorted lists hold the entries of `fs`.
  have pf : (sortEntries fs).Perm fs := List.mergeSort_perm fs _
  have pg : (sortEntries gs).Perm fs := (List.mergeSort_perm gs _).trans h.symm
  -- Two entries of `fs` with one key are one entry.
  have huniq := one_entry_per_key fs hd
  -- Two sorted lists of the same entries are one list.
  refine List.Perm.eq_of_sorted (le := fun a b => lexLe a.1 b.1 = true) ?_ ?_ ?_
    (pf.trans pg.symm)
  -- Entries no later than each other have one key, so they are one entry.
  · intro a b ha hb h1 h2
    exact huniq a (pf.mem_iff.mp ha) b (pg.mem_iff.mp hb) (lexLe_antisymm _ _ h1 h2)
  -- Merge sort sorts.
  · exact List.sorted_mergeSort (fun a b c => lexLe_trans a.1 b.1 c.1)
      (fun a b => lexLe_total a.1 b.1) fs
  -- Both of them.
  · exact List.sorted_mergeSort (fun a b c => lexLe_trans a.1 b.1 c.1)
      (fun a b => lexLe_total a.1 b.1) gs

/-! ## JSON numbers: `1` and `1.0` are one number -/

-- A JSON number as it is parsed: written as an integer or as a float (`F`).
inductive Num (F : Type) where
  -- `1`: an integer in `i64`'s range.
  | int (i : Int)
  -- `1.0`, `0.5`, or an integer past that range, taken as its nearest float.
  | float (f : F)

-- A number's standard form. `whole f` is the integer a float stands for, when it is one in
-- `i64`'s range.
def normNum {F : Type} (whole : F → Option Int) : Num F → Num F
  -- An integer is its own.
  | .int i => .int i
  -- A float that is a whole number is that integer.
  | .float f =>
    match whole f with
    -- Whole: the integer.
    | some i => .int i
    -- Not whole, or out of range: the float.
    | none => .float f

-- GREEN: an integer and the float of the same value have one standard form, so they are in one
-- group, as a filter finds them equal.
theorem green_one_number {F : Type} (whole : F → Option Int) {f : F} {i : Int}
    (h : whole f = some i) : normNum whole (.float f) = normNum whole (.int i) := by
  -- The float is that integer.
  simp [normNum, h]

-- GREEN: two different integers in `i64`'s range stay different, however large: none is rounded
-- to a float, as the index's JSON encoding does.
theorem green_integers_differ {F : Type} (whole : F → Option Int) {i j : Int}
    (h : normNum whole (.int i) = normNum whole (.int j)) : i = j := by
  -- Each is its own standard form.
  simpa [normNum] using h

/-! ## Blobs: hex text or raw bytes -/

-- A blob field's value as it is stored.
inductive Blob where
  -- The text the user wrote, which should be hex in either case.
  | text (t : Bytes)
  -- The bytes themselves.
  | raw (b : Bytes)

-- What a stored value stands for.
inductive BlobMeaning where
  -- These bytes.
  | bytes (b : Bytes)
  -- A text that is not hex, so only itself.
  | badText (t : Bytes)

section
-- The hex decoder, and the index's bytes for a row of bytes.
variable (unhex : Bytes → Option Bytes) (encB : Bytes → Bytes)

-- What a stored value stands for: the bytes, when there are any.
def meaning : Blob → BlobMeaning
  -- Raw bytes are themselves.
  | .raw b => .bytes b
  -- A text is what its hex says, or itself.
  | .text t =>
    match unhex t with
    -- Hex.
    | some b => .bytes b
    -- Not hex.
    | none => .badText t

-- The bytes of what a stored value stands for.
def writeMeaning : BlobMeaning → Bytes
  -- Bytes, as the index writes them.
  | .bytes b => encB b
  -- A text that is not hex: its own marker, then the text.
  | .badText t => textMark :: encB t

-- The bytes of a stored blob.
def writeBlob (v : Blob) : Bytes := writeMeaning encB (meaning unhex v)

-- Two stored blobs are written alike exactly when they stand for the same thing: `AB`, `ab` and
-- the byte 0xAB are one blob, and no two blobs, nor a blob and a bad text, are ever one.
theorem writeBlob_eq_iff (hi : ∀ x y, encB x = encB y → x = y)
    (hmark : ∀ x t, encB x ≠ textMark :: t) (v w : Blob) :
    writeBlob unhex encB v = writeBlob unhex encB w ↔ meaning unhex v = meaning unhex w := by
  -- Only what they stand for matters.
  unfold writeBlob
  -- Bytes or bad text, on each side.
  cases meaning unhex v <;> cases meaning unhex w
  -- Both bytes: the index's writer joins no two.
  · simp only [writeMeaning, BlobMeaning.bytes.injEq]
    exact ⟨hi _ _, fun e => by rw [e]⟩
  -- Bytes and a bad text: the marker tells them apart.
  · simp [writeMeaning, hmark]
  -- The other way round.
  · simp [writeMeaning, (hmark _ _).symm]
  -- Both bad texts: the same marker, then the index's writer.
  · simp only [writeMeaning, List.cons.injEq, true_and, BlobMeaning.badText.injEq]
    exact ⟨hi _ _, fun e => by rw [e]⟩

-- RED (blob written as stored): `ab` (0x61 0x62) as text and the byte 0xAB it stands for give
-- different bytes, so one blob would be in two groups.
theorem red_stored_blob_splits (hi : ∀ x y, encB x = encB y → x = y) :
    encB [0x61, 0x62] ≠ encB [0xAB] := by
  -- Equal bytes would mean equal rows.
  intro e
  -- And they are not.
  exact absurd (hi _ _ e) (by decide)
end

/-! ## RED witnesses: each part of the array encoding is needed -/

-- RED (no count): written as a marker and its elements only, nothing says where an inner array
-- ends, so the JSON arrays `[[1], 2]` and `[[1, 2]]` give the same bytes. (0x89 and 0x8a are the
-- index's bytes for 1 and 2.)
theorem red_uncounted_arrays_collide :
    -- `[[1], 2]`: a marker, the inner marker, 1, then 2.
    arrMark :: ((arrMark :: [0x89]) ++ [0x8a]) =
      -- `[[1, 2]]`: a marker, the inner marker, 1 and 2.
      arrMark :: (arrMark :: ([0x89] ++ [0x8a])) :=
  -- The same four bytes.
  rfl

-- GREEN: with the counts the same two arrays differ.
theorem green_counted_arrays_differ :
    write (S := Nat) (fun s => [s]) id (.arr [.arr [.scalar 0x89], .scalar 0x8a]) ≠
      write (S := Nat) (fun s => [s]) id (.arr [.arr [.scalar 0x89, .scalar 0x8a]]) := by
  -- The outer counts are 2 and 1.
  decide

-- The text key the `groupBy` node builds today for an array of strings: the elements with a
-- comma (0x2c) between them.
def joinComma : List Bytes → Bytes
  -- No elements.
  | [] => []
  -- The last element.
  | [x] => x
  -- An element, a comma, the others.
  | x :: xs => x ++ 0x2c :: joinComma xs

-- RED (today's text key): `["a,b"]` and `["a", "b"]` give the same text, so two documents with
-- different arrays are in one group (#4019).
theorem red_text_key_joins_arrays :
    joinComma [[0x61, 0x2c, 0x62]] = joinComma [[0x61], [0x62]] :=
  -- Both are "a,b".
  rfl

end ViewGroupValue
