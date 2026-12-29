-- Rust: crates/engine/query/src/plan/type_join/type_join_many/children.rs scan_children_of, build_grouped_array
-- Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits
namespace GroupRelationPage

def scan {α : Type} (grouped : Bool) (rows : List α) (offset cap : Nat) :=
  if grouped then rows else rows.take (offset + cap)

def window {α : Type} (rows : List α) (offset cap : Nat) :=
  (rows.drop offset).take cap

theorem complete {α β : Type} (group : List α → List β) (rows : List α) (offset cap : Nat) :
    window (group (scan true rows offset cap)) offset cap = window (group rows) offset cap := by
  rfl

theorem ungrouped {α : Type} (rows : List α) (offset cap : Nat) :
    window (scan false rows offset cap) offset cap = window rows offset cap := by
  simp [window, scan, List.drop_take, Nat.add_sub_cancel_left, List.take_take]

theorem lost_member : (scan false [1,1,2] 0 1).count 1 ≠ [1,1,2].count (1 : Nat) := by decide

end GroupRelationPage
