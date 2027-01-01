/-!
A caller selects several first-field values and asks for both fields in reverse.
The index walks each matching prefix forward. The planner must never page those
rows before it orders the varying suffix within each prefix.
Without an explicit order the caller’s operand order must not change, and an offset must skip the requested rows.

Rust: crates/engine/query/src/planner/index_selection/conditions.rs
`can_be_ordered_by_filtered_index`, `filtered_index_order_prefix`
Rust: crates/engine/query/src/planner/index_selection/filter_to_scan.rs
`filter_to_index_scan`
-/
namespace MembershipOrder -- Each bucket lists the second keys within one matching prefix.

-- Each physical membership lookup scans its suffix forward. To reverse
-- the whole key, reverse the lookup order AND sort each equal prefix.
def backward (buckets : List (List Nat)) := buckets.reverse.flatMap List.reverse -- reverse equal-prefix rows

-- Reversing groups and their contents gives exactly the reversed index order.
theorem all_rows (buckets : List (List Nat)) : -- every position, including duplicate prefixes
    backward buckets = buckets.flatten.reverse := by -- The result must reverse the entire ordered stream.
  induction buckets with -- Add one more prefix bucket at a time.
  | nil => rfl -- An empty index yields no rows in either direction.
  | cons head tail ih => -- Put the first bucket after all remaining buckets.
    simp only [backward, List.reverse_cons, List.flatMap_append, List.flatMap_cons, -- Reverse the bucket order, then expand each suffix.
      List.flatMap_nil, List.append_nil, List.flatten_cons, List.reverse_append] at * -- Split off the first bucket on both sides.
    rw [ih] -- The remaining buckets already agree by induction.

-- Any page of that order agrees with a full sort followed by paging.
theorem page (buckets : List (List Nat)) (skip size : Nat) : -- limit comes after the suffix sort
    ((backward buckets).drop skip).take size = ((buckets.flatten.reverse).drop skip).take size := by -- Skipping and taking rows must give the same slice.
  rw [all_rows] -- Both pagers see the same completely reversed input.

-- Reversing only the group order fails even on two pairs.
theorem first_page : -- reversing only the operands starts on the wrong row
    backward [[11,12],[21,22]] ≠ [[11,12],[21,22]].reverse.flatten := by decide -- The first answer must be 22 rather than 21.

end MembershipOrder -- No row is skipped until the complete order is known.
