import Std

/-!
# DocIDBitmap: live membership survives blind bitmap merges

This model abstracts the range encoding in
`crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs` to the IDs
it represents. A collection bitmap has two monotone sets: IDs that were ever
present, and IDs whose document was deleted. The live set is present minus
deleted. A merge appends both components, so concurrent writers commute and
never lose a mark. The theorems cover membership, union/intersection/difference,
and the live set after local create/delete marks and concurrent merges.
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

end State

end DocIDBitmap
