-- Rust: crates/engine/query/src/planner/view_builder.rs build_view_mapping, build_view_plan
-- Rust: crates/engine/query/src/planner/cached_view_builder.rs build_cached_view_plan
-- Rust: crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates
namespace ViewRelationCount

inductive Projection where
  | hidden | direct | aliased

def publicList {α : Type} (p : Projection) (children : List α) : Option (List α) :=
  match p with
  | .hidden => none
  | _ => some children

def readCount {α : Type} (p : Projection) (children : List α) : Nat × Option (List α) :=
  let visible := publicList p children
  let input := visible.getD children
  (input.length, visible)

theorem count_independent {α : Type} (p : Projection) (children : List α) :
    (readCount p children).1 = children.length := by
  cases p <;> rfl

theorem no_leak {α : Type} (children : List α) :
    readCount .hidden children = (children.length, none) := by
  rfl

end ViewRelationCount
