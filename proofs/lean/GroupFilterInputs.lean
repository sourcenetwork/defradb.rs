-- Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
-- Rust: crates/engine/query/src/mapper/filter/inspection.rs referenced_fields
namespace GroupFilterInputs

structure Row where
  accepted : Bool
  points : Nat

def scan (visible predicate : Bool) (row : Row) :=
  if visible || predicate then row.accepted else false

def values (visible : Bool) (rows : List Row) :=
  (rows.filter (scan visible true)).map Row.points

theorem predicate_preserved (visible : Bool) (rows : List Row) :
    values visible rows = (rows.filter Row.accepted).map Row.points := by
  cases visible <;> rfl

theorem reductions (rows : List Row) :
    ((values false rows).length, (values false rows).sum) =
    ((values true rows).length, (values true rows).sum) := by
  rw [predicate_preserved, predicate_preserved]

theorem missing_loses_match : scan false false ⟨true, 10⟩ ≠ true := by decide

end GroupFilterInputs
