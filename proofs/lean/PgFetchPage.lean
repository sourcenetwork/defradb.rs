-- Rust: crates/database/pg-compat/src/bridge/dml.rs fetch_limit, describe_target, translate_query
namespace PgFetchPage

inductive Bound where
  | absent | omitted | count (n : Nat) | unsupported

def page {α : Type} (rows : List α) (offset : Nat) (bound : Bound) : Option (List α) :=
  let rest := rows.drop offset
  match bound with
  | .absent => some rest
  | .omitted => some (rest.take 1)
  | .count n => some (rest.take n)
  | .unsupported => none

theorem default_one {α : Type} (rows : List α) (offset : Nat) :
    page rows offset .omitted = page rows offset (.count 1) := rfl

theorem no_rows {α : Type} (rows : List α) (offset : Nat) :
    page rows offset (.count 0) = some [] := rfl

theorem length_bound {α : Type} (rows : List α) (offset n : Nat) :
    (page rows offset (.count n)).map List.length = some (min n (rows.length - offset)) := by
  simp [page]

theorem refused {α : Type} (rows : List α) (offset : Nat) :
    page rows offset .unsupported ≠ page rows offset .absent := by simp [page]

end PgFetchPage
