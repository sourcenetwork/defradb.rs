-- Rust: crates/foundation/schema/src/field_kind.rs, FieldKind::deserialize.
-- A caller supplies a numeric tag. Only assigned tags may survive a read,
-- and a successful write must reproduce the original number.
namespace FieldCode -- Abstract numeric wire identity, not enum layout.

def decode (n : Nat) : Option Nat := -- Keep the full magnitude until the check.
  if n ≤ 15 ∨ (18 ≤ n ∧ n ≤ 31) then some n else none -- Exclude reserved slots 16 and 17.

-- A successfully decoded tag has exactly its original wire value.
theorem exactTag (n tag : Nat) (ok : decode n = some tag) : tag = n := by -- Inspect acceptance.
  unfold decode at ok -- Expand the check.
  split at ok <;> simp_all -- Refusal cannot produce an assigned code.

-- Neither a reserved byte nor an oversized number can become None's tag.
theorem refused (n : Nat) (gap : n = 16 ∨ n = 17 ∨ 31 < n) : decode n = none := by -- Check the gaps.
  exact if_neg (by omega) -- Neither assigned interval can apply.

-- Zero is itself assigned and must not be confused with refusal.
theorem zero : decode 0 = some 0 := rfl -- It is in the first interval.

end FieldCode -- The native tests cover every assigned discriminant.
