import Std

/-!
# DocIDBitmap: live membership survives blind bitmap merges

This model abstracts the range encoding in
`crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs` to the IDs
it represents. A collection bitmap has two monotone sets: IDs that were ever
present, and IDs whose document was deleted. The live set is present minus
deleted. A merge appends both components, so concurrent writers commute and
never lose a mark. The theorems cover membership, union/intersection/difference,
the live set after local create/delete marks and concurrent merges, and the
byte encoding of a state and an operand (`Codec`): canonical values round-trip
and the decoder accepts only canonical ones.
-/

namespace DocIDBitmap

-- Document short IDs are natural numbers in this set model.
abbrev DocId := Nat

-- A finite set of document IDs, represented by a list and read by membership.
structure Bitmap where
  -- The represented IDs; duplicates do not change membership.
  ids : List DocId
deriving DecidableEq, Repr

namespace Bitmap

-- The empty bitmap.
def empty : Bitmap := ⟨[]⟩

-- Membership in a bitmap.
def contains (bitmap : Bitmap) (id : DocId) : Prop := id ∈ bitmap.ids

-- Membership is decidable because the represented IDs are a list.
instance containsDecidable (bitmap : Bitmap) (id : DocId) : Decidable (bitmap.contains id) := by
  unfold contains
  infer_instance

-- The number of distinct IDs represented by a bitmap.
def count (bitmap : Bitmap) : Nat := bitmap.ids.eraseDups.length

-- The union of two bitmaps.
def union (left right : Bitmap) : Bitmap := ⟨left.ids ++ right.ids⟩

-- The intersection of two bitmaps.
def intersection (left right : Bitmap) : Bitmap :=
  ⟨left.ids.filter (fun id => decide (right.contains id))⟩

-- The IDs of the left bitmap that are not in the right bitmap.
def difference (left right : Bitmap) : Bitmap :=
  ⟨left.ids.filter (fun id => ! decide (right.contains id))⟩

-- Union membership is exactly membership in either input.
theorem mem_union_iff (left right : Bitmap) (id : DocId) :
    (left.union right).contains id ↔ left.contains id ∨ right.contains id := by
  simp [contains, union]

-- Intersection membership is exactly membership in both inputs.
theorem mem_intersection_iff (left right : Bitmap) (id : DocId) :
    (left.intersection right).contains id ↔ left.contains id ∧ right.contains id := by
  simp [contains, intersection]

-- Difference membership is exactly membership in the left and not the right.
theorem mem_difference_iff (left right : Bitmap) (id : DocId) :
    (left.difference right).contains id ↔ left.contains id ∧ ¬ right.contains id := by
  simp [contains, difference]

-- A bitmap's count is the length of its distinct represented IDs.
theorem count_eq_eraseDups_length (bitmap : Bitmap) :
    bitmap.count = bitmap.ids.eraseDups.length := rfl

end Bitmap

-- The persisted bitmap state: IDs ever present, and IDs known deleted.
structure State where
  -- IDs whose document has been stored.
  present : List DocId
  -- IDs whose document has a deletion mark.
  deleted : List DocId
deriving DecidableEq, Repr

namespace State

-- The live set is every present ID without a deletion mark.
def live (state : State) : Bitmap :=
  ⟨state.present.filter (fun id => ! decide (id ∈ state.deleted))⟩

-- Mark one document ID present, without removing an existing deletion mark.
def markLive (state : State) (id : DocId) : State :=
  ⟨id :: state.present, state.deleted⟩

-- Mark one document ID deleted, leaving its presence history intact.
def markDeleted (state : State) (id : DocId) : State :=
  ⟨state.present, id :: state.deleted⟩

-- Merge two states componentwise by set union, represented as list append.
def merge (left right : State) : State :=
  ⟨left.present ++ right.present, left.deleted ++ right.deleted⟩

-- Live membership means present and not deleted.
theorem mem_live_iff (state : State) (id : DocId) :
    (state.live).contains id ↔ id ∈ state.present ∧ id ∉ state.deleted := by
  simp [live, Bitmap.contains]

-- A present ID that was not deleted is live after marking it live.
theorem mem_live_markLive (state : State) (id : DocId) (notDeleted : id ∉ state.deleted) :
    (state.markLive id).live.contains id := by
  simp [markLive, live, Bitmap.contains, notDeleted]

-- Marking an ID deleted keeps it out of the live set.
theorem not_mem_live_markDeleted (state : State) (id : DocId) :
    ¬ (state.markDeleted id).live.contains id := by
  simp [markDeleted, live, Bitmap.contains]

-- A merged ID is live exactly when either input has it present and neither
-- input marks it deleted: a deletion always wins over a concurrent presence.
theorem live_merge (left right : State) (id : DocId) :
    (merge left right).live.contains id ↔
      (id ∈ left.present ∨ id ∈ right.present) ∧
        id ∉ left.deleted ∧ id ∉ right.deleted := by
  simp [merge, live, Bitmap.contains, List.mem_append, List.mem_filter]
  constructor
  · intro h
    rcases h with ⟨held, notLeft, notRight⟩ | ⟨held, notLeft, notRight⟩
    · exact ⟨Or.inl held, notLeft, notRight⟩
    · exact ⟨Or.inr held, notLeft, notRight⟩
  · intro h
    rcases h with ⟨held | held, notLeft, notRight⟩
    · exact Or.inl ⟨held, notLeft, notRight⟩
    · exact Or.inr ⟨held, notLeft, notRight⟩

-- Merging states is commutative for live membership.
theorem merge_comm (left right : State) (id : DocId) :
    (merge left right).live.contains id ↔ (merge right left).live.contains id := by
  rw [live_merge, live_merge]
  constructor <;> intro h
  · exact ⟨h.1.elim (fun held => Or.inr held) (fun held => Or.inl held), h.2.2, h.2.1⟩
  · exact ⟨h.1.elim (fun held => Or.inr held) (fun held => Or.inl held), h.2.2, h.2.1⟩

-- Merging states is associative for live membership.
theorem merge_assoc (first second third : State) (id : DocId) :
    (merge (merge first second) third).live.contains id ↔
      (merge first (merge second third)).live.contains id := by
  simp [live_merge, merge, or_assoc, and_assoc, and_left_comm, and_right_comm]

-- Merging a state with itself has the same live membership.
theorem merge_idem (state : State) (id : DocId) :
    (merge state state).live.contains id ↔ state.live.contains id := by
  simp [merge, live, Bitmap.contains, List.mem_append, List.mem_filter]

-- A merge does not lose a presence mark held by either input.
theorem merge_keeps_present (left right : State) (id : DocId) (held : id ∈ left.present) :
    id ∈ (merge left right).present := by
  simp [merge, held]

-- A merge does not lose a deletion mark held by either input.
theorem merge_keeps_deleted (left right : State) (id : DocId) (held : id ∈ right.deleted) :
    id ∈ (merge left right).deleted := by
  simp [merge, held]

-- The state writer the open's rebuild uses: a stored state holding exactly the
-- given IDs, which the store's merge folds every later mark onto.
def stateFromIds (present deleted : List DocId) : State := ⟨present, deleted⟩

-- The rebuild's state holds exactly the IDs it was given, so a bitmap rebuilt
-- from a collection's live rows starts at that collection's live set.
theorem live_stateFromIds (present deleted : List DocId) (id : DocId) :
    (State.live (stateFromIds present deleted)).contains id ↔ id ∈ present ∧ id ∉ deleted := by
  simp [stateFromIds, State.live, Bitmap.contains]

end State

namespace Codec

-- The encoding, in plain words: a stored value writes each set as a count of
-- ranges and then each range's first and last ID, every number as a
-- little-endian base-128 varint (seven bits per byte, the top bit saying
-- "more follows"). Bytes are naturals below 256 here. The decoder refuses a
-- set whose ranges are not canonical: a zero or reversed range, or one that
-- touches or overlaps the range before it. What must hold: every canonical
-- value reads back as itself, and nothing non-canonical is ever accepted.
-- Not modelled: the type-tag framing every operand shares (`merge::encode`),
-- and the decoder's ten-byte limit, which no `u64` the encoder writes reaches.

-- Write one number as a varint: low seven bits first, top bit set while more
-- bytes follow.
def encodeVarint (n : Nat) : List Nat :=
  if n < 128 then [n] else (n % 128 + 128) :: encodeVarint (n / 128)
termination_by n
decreasing_by omega

-- Read one varint, returning the number and the bytes after it.
def decodeVarint : List Nat → Option (Nat × List Nat)
  | [] => none
  | b :: rest =>
    if b < 128 then some (b, rest)
    else match decodeVarint rest with
      | some (v, r) => some (b - 128 + 128 * v, r)
      | none => none

-- Promise: every number reads back from its varint, leaving what followed.
theorem varint_roundtrip (n : Nat) (rest : List Nat) :
    decodeVarint (encodeVarint n ++ rest) = some (n, rest) := by
  induction n using Nat.strongRecOn generalizing rest with
  | ind n ih =>
    unfold encodeVarint
    by_cases small : n < 128
    · simp [small, decodeVarint]
    · have notSmall : ¬ (n % 128 + 128 < 128) := by omega
      have lt : n / 128 < n := by omega
      simp only [small, if_false, List.cons_append, decodeVarint, notSmall, ih (n / 128) lt]
      congr 2
      have := Nat.mod_add_div n 128
      omega

-- Whether a range may follow the previous range's end: it starts above zero,
-- does not end before it starts, and leaves a gap after the previous range.
def fits (prev : Option Nat) (s e : Nat) : Bool :=
  s != 0 && decide (s ≤ e) && (match prev with | none => true | some p => decide (p + 1 < s))

-- Whether a list of ranges is canonical: every range fits after the one
-- before it.
def canon : Option Nat → List (Nat × Nat) → Bool
  | _, [] => true
  | prev, (s, e) :: rs => fits prev s e && canon (some e) rs

-- Write each range's first and last ID.
def encodePairs : List (Nat × Nat) → List Nat
  | [] => []
  | (s, e) :: rs => encodeVarint s ++ encodeVarint e ++ encodePairs rs

-- Read `k` ranges, refusing any that does not fit after the previous one.
def decodePairs : Nat → Option Nat → List Nat → Option (List (Nat × Nat) × List Nat)
  | 0, _, bs => some ([], bs)
  | k + 1, prev, bs =>
    match decodeVarint bs with
    | none => none
    | some (s, bs1) =>
      match decodeVarint bs1 with
      | none => none
      | some (e, bs2) =>
        if fits prev s e then
          match decodePairs k (some e) bs2 with
          | none => none
          | some (rs, r) => some ((s, e) :: rs, r)
        else none

-- Promise: canonical ranges read back as themselves.
theorem pairs_roundtrip (rs : List (Nat × Nat)) (prev : Option Nat) (rest : List Nat)
    (ok : canon prev rs = true) :
    decodePairs rs.length prev (encodePairs rs ++ rest) = some (rs, rest) := by
  induction rs generalizing prev with
  | nil => simp [decodePairs, encodePairs]
  | cons head tail ih =>
    obtain ⟨s, e⟩ := head
    simp only [canon, Bool.and_eq_true] at ok
    simp only [List.length_cons, encodePairs, List.append_assoc, decodePairs,
      varint_roundtrip, ok.1, if_true, ih (some e) ok.2]

-- Promise: ranges the reader accepts are canonical.
theorem pairs_canonical (k : Nat) (prev : Option Nat) (bs : List Nat)
    (rs : List (Nat × Nat)) (r : List Nat)
    (decoded : decodePairs k prev bs = some (rs, r)) : canon prev rs = true := by
  induction k generalizing prev bs rs with
  | zero =>
    simp [decodePairs] at decoded
    rw [decoded.1]; rfl
  | succ k ih =>
    simp only [decodePairs] at decoded
    cases h1 : decodeVarint bs with
    | none => simp [h1] at decoded
    | some p1 =>
      obtain ⟨s, bs1⟩ := p1
      cases h2 : decodeVarint bs1 with
      | none => simp [h1, h2] at decoded
      | some p2 =>
        obtain ⟨e, bs2⟩ := p2
        by_cases f : fits prev s e = true
        · cases h3 : decodePairs k (some e) bs2 with
          | none => simp [h1, h2, f, h3] at decoded
          | some p3 =>
            obtain ⟨tail, r'⟩ := p3
            simp only [h1, h2, f, if_true, h3, Option.some.injEq, Prod.mk.injEq] at decoded
            rw [← decoded.1]
            simp [canon, f, ih (some e) bs2 tail (by rw [h3, decoded.2])]
        · simp [h1, h2, f] at decoded

-- The encoded set: how many ranges, then each range's first and last ID.
def encodeBody (rs : List (Nat × Nat)) : List Nat :=
  -- the range count leads, the ranges follow in order
  encodeVarint rs.length ++ encodePairs rs

-- Read a set: the range count, then that many canonical ranges.
def decodeBody (bs : List Nat) : Option (List (Nat × Nat) × List Nat) :=
  -- a missing count is malformed; otherwise read that many ranges
  match decodeVarint bs with
  | none => none
  | some (k, r) => decodePairs k none r

-- Promise: a canonical set reads back as itself, leaving what followed it.
theorem body_roundtrip (rs : List (Nat × Nat)) (rest : List Nat) (ok : canon none rs = true) :
    decodeBody (encodeBody rs ++ rest) = some (rs, rest) := by
  -- the count reads back, then the ranges do
  simp only [decodeBody, encodeBody, List.append_assoc, varint_roundtrip, pairs_roundtrip rs none rest ok]

-- Promise: whatever set the decoder accepts is canonical.
theorem body_canonical (bs : List Nat) (rs : List (Nat × Nat)) (r : List Nat)
    (decoded : decodeBody bs = some (rs, r)) : canon none rs = true := by
  -- the count read cannot fail, and the ranges come from the checked reader
  unfold decodeBody at decoded
  cases h : decodeVarint bs with
  | none => simp [h] at decoded
  | some p =>
    obtain ⟨k, r'⟩ := p
    simp only [h] at decoded
    exact pairs_canonical k none r' rs r decoded

-- The stored state and a merge operand: the present set, then the deleted set.
def encodeState (present deleted : List (Nat × Nat)) : List Nat :=
  -- the two sets back to back
  encodeBody present ++ encodeBody deleted

-- Read a state: two sets and nothing after them.
def decodeState (bs : List Nat) : Option (List (Nat × Nat) × List (Nat × Nat)) :=
  -- each set must read, and trailing bytes make the value malformed
  match decodeBody bs with
  | none => none
  | some (present, r) =>
    match decodeBody r with
    | some (deleted, []) => some (present, deleted)
    | _ => none

-- Promise: a state of two canonical sets reads back as itself.
theorem state_roundtrip (present deleted : List (Nat × Nat))
    (okPresent : canon none present = true) (okDeleted : canon none deleted = true) :
    decodeState (encodeState present deleted) = some (present, deleted) := by
  -- the present set reads back leaving the deleted set, which leaves nothing
  have tail := body_roundtrip deleted [] okDeleted
  rw [List.append_nil] at tail
  simp only [decodeState, encodeState, body_roundtrip present _ okPresent, tail]

-- Promise: both sets of any state the decoder accepts are canonical.
theorem state_canonical (bs : List Nat) (present deleted : List (Nat × Nat))
    (decoded : decodeState bs = some (present, deleted)) :
    canon none present = true ∧ canon none deleted = true := by
  -- each set came from the checked set reader
  unfold decodeState at decoded
  cases h1 : decodeBody bs with
  | none => simp [h1] at decoded
  | some p =>
    obtain ⟨p', r⟩ := p
    cases h2 : decodeBody r with
    | none => simp [h1, h2] at decoded
    | some q =>
      obtain ⟨d', r'⟩ := q
      cases r' with
      | cons _ _ => simp [h1, h2] at decoded
      | nil =>
        simp only [h1, h2, Option.some.injEq, Prod.mk.injEq] at decoded
        rw [← decoded.1, ← decoded.2]
        exact ⟨body_canonical bs p' r h1, body_canonical r d' [] h2⟩

end Codec

end DocIDBitmap
