-- A reader asks about the length of a list, sometimes also about one of its elements.
-- Every slot, even a null or duplicate, counts once. A missing list has no length.
-- An index may find an element, but it may not replace the check on the whole list.
-- Rust: crates/engine/query/src/mapper/filter/eval/operators.rs eval_op, eval_conditions_on_value
-- Rust: crates/engine/query/src/mapper/filter/filter_impl.rs Filter::eval_conditions
-- Rust: crates/engine/query/src/planner/index_selection/types.rs FieldCondition::parse_with_path

namespace ScalarListCount -- Keep these names local to the list filter.

variable {α : Type} -- Any scalar type can be stored in a slot.

-- A reference reader walks every slot, including blanks, without inspecting its value.
def slots : List (Option α) → Nat -- Count how many steps that walk takes.
  | [] => 0 -- No step is needed to read an empty list.
  | _ :: rest => 1 + slots rest -- One step visits the first slot, then we walk the rest.

-- The stored length always agrees with walking every position once.
theorem length_counts_slots (xs : List (Option α)) : xs.length = slots xs := by -- Take any list.
  induction xs with -- Build it one slot at a time.
  | nil => rfl -- Both counts start at zero.
  | cons x xs ih => simp [slots, ih, Nat.add_comm] -- Both add one, whichever value was added.

-- Model each integer comparison as a test on a natural number.
def accepts (checks : List (Nat → Bool)) : Option (List (Option α)) → Bool -- Test one field.
  | none => false -- A null or missing list cannot pass, even for inequality.
  | some xs => checks.all (fun test => test xs.length) -- Every comparison sees the same length.

-- No integer comparison block can turn an absent list into an empty one.
theorem absent_rejected (checks : List (Nat → Bool)) : -- Choose any comparison block.
    accepts (α := α) checks none = false := by -- A missing list fails that block.
  rfl -- This is the absent branch of the filter.

-- Every comparison must pass on the number of slots, not just one of them.
theorem compares_slots (xs : List (Option α)) (checks : List (Nat → Bool)) : -- Fix a list and its tests.
    accepts checks (some xs) = true ↔ ∀ test ∈ checks, test (slots xs) = true := by -- Ask each test in turn.
  simp [accepts, length_counts_slots] -- Replace the stored length by the walk and expand “all”.

-- Even a candidate found by an element index must pass the separate length test.
theorem indexed_any (xs : List (Option α)) (checks : List (Nat → Bool)) -- Choose the list and tests.
    (hit : Option α → Bool) (candidate : Bool) -- The element test and the index's answer.
    (complete : xs.any hit = true → candidate = true) : -- The index may overselect, but not miss a hit.
    (candidate && accepts checks (some xs) && xs.any hit) = -- Check the candidate on the whole row.
    (checks.all (fun test => test (slots xs)) && xs.any hit) := by -- Compare with a scan of every row.
  cases h : xs.any hit with -- Does the list have an element that passes?
  | false => simp -- Without a matching element neither plan returns the row.
  | true => simp [complete h, accepts, length_counts_slots] -- A hit reaches the same length check in both plans.

end ScalarListCount -- This ends the list filter proof.
