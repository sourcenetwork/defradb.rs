/-!
A SQL client creates a table with character columns.
The backing string type cannot enforce a character bound or fixed-width padding.
Reject the table instead of storing unbounded values in those columns.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`translate_create_table`
-/
namespace PgCharacterWidth -- A SQL client creates a table with character columns.

inductive Column where -- A client can choose three character storage families.
  | text -- Text has neither a bound nor padding.
  | varying (width : Option Nat) -- A varying column may declare a maximum width.
  | fixed (width : Option Nat) -- A fixed column needs padding even at the default width.

def supported : Column → Bool -- Only unconstrained strings have a faithful representation.
  | .text | .varying none => true -- Keep the original text exactly.
  | .varying (some _) | .fixed _ => false -- A string alone cannot enforce the requested width.

-- A constrained column prevents publication at any position.
theorem refuse (earlier later : List Column) (c : Column) (bad : supported c = false) : -- Earlier fields cannot commit alone.
    (earlier ++ c :: later).all supported = false := by -- The unsupported field vetoes the whole declaration.
  simp [bad] -- The failed check cannot be rescued by another field.

-- Check fixed widths including the omitted width, bounded varying columns and the two legal forms.
theorem forms (n : Nat) (width : Option Nat) : -- A bound of any size matters.
    supported (.fixed width) = false ∧ supported (.varying (some n)) = false ∧ -- Constrained declarations fail.
    supported .text = true ∧ supported (.varying none) = true := by -- Ordinary strings still work.
  exact ⟨rfl, rfl, rfl, rfl⟩ -- Evaluate each constructor directly.

end PgCharacterWidth -- Only unconstrained character declarations can publish ordinary string columns.
