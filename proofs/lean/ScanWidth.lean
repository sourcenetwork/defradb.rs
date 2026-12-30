/-!
A storage reader can ask for a prefix and either or both endpoints.
It must never read past the declared fields, ignore an upper or lower bound,
reject a full exact match, or count two bounds on one field twice.

Rust: crates/engine/storage/src/index/range_iterator.rs
`RangeIterator::new_prefix_with`, `RangeIterator::new_range`, `check_width`
-/
namespace ScanWidth -- A storage reader can ask for a prefix and either or both endpoints.

def needed (count : Nat) (lower upper : Bool) : Nat := -- Count fields, not endpoint values.
  count + if lower || upper then 1 else 0 -- Both endpoints share the next field.

-- Every accepted equality component has a description.
theorem prefix_fits (p n : Nat) (l u : Bool) (ok : needed p l u ≤ n) : p ≤ n := by -- Forget any end field.
  exact Nat.le_trans (Nat.le_add_right p _) ok -- A bound cannot reduce the width.

-- An actual bound must address a field strictly before the end.
theorem bound_fits (p n : Nat) (l u : Bool) (someEnd : (l || u) = true) -- One or both limits are set.
    (ok : needed p l u ≤ n) : p < n := by -- The next field has a legal index.
  simpa [needed, someEnd] using ok -- The requested width includes one successor.

-- An exact match may consume the last declared field.
theorem exact (n : Nat) : needed n false false = n := by rfl -- No unused field is required.

-- Adding the opposite endpoint cannot increase an already bounded width.
theorem both (p : Nat) : needed p true true = needed p true false := by rfl -- Both constrain one field.

end ScanWidth -- Every encoded field has a declaration and both bounds share one field.
