-- A version can declare a full-text index in SDL or add one later. A reader
-- must distinguish a missing field index from one waiting for a rebuild.
-- Rust: crates/database/db/src/collection/index_status.rs IndexStatuses::load_for
-- and crates/database/db/src/collection/mod.rs Collection::fulltext_index_for_query.
namespace FulltextRead
-- An index can answer, be unavailable, or be absent on the selected version.
inductive Answer where
  | scores | notReady | missing  -- Only notReady stops the query.
-- Skip the debt lookup only when neither list has any indexes.
def loadedDebt (ordinary sdl : List String) (owed : Bool) : Bool :=
  if ordinary.isEmpty && sdl.isEmpty then false else owed  -- Dynamic indexes live in ordinary.
-- Project each list to its full-text field names; ordinary can also have unrelated entries.
def readField (ordinary sdl dynamic : List String) (field : String) (owed built : Bool) : Answer :=
  let debt := loadedDebt ordinary sdl owed  -- The posting transaction supplies these statuses.
  if field ∈ sdl then  -- Writers install the directive last, even on a name collision.
    if debt then .notReady else .scores  -- Only the rebuild can hide it.
  else if field ∈ dynamic then  -- A dynamic index must also have finished building.
    if debt || !built then .notReady else .scores  -- Neither reason to wait may be ignored.
  else .missing  -- No declaration means no postings and no refusal.
-- An SDL index needs no other index on its collection to observe the debt.
theorem declared_visibility (ordinary sdl dynamic : List String) (field : String) (owed built : Bool)
    (declared : field ∈ sdl) :  -- Even an unfinished dynamic namesake cannot shadow it.
    readField ordinary sdl dynamic field owed built = (if owed then .notReady else .scores) := by
  cases sdl <;> simp_all [readField, loadedDebt]  -- The empty list cannot contain this field.
-- Without an SDL namesake, a dynamic index needs both a completed build and a settled rebuild.
theorem dynamic_visibility (ordinary sdl dynamic : List String) (field : String) (owed built : Bool)
    (stored : field ∈ ordinary) (indexed : field ∈ dynamic) (noSDL : field ∉ sdl) :  -- SDL would win a collision.
    readField ordinary sdl dynamic field owed built = (if owed || !built then .notReady else .scores) := by
  cases ordinary <;> simp_all [readField, loadedDebt]  -- A stored entry rules out skipping the lookup.
-- Other fields' indexes cannot turn an absent index into a refusal.
theorem sibling_missing (ordinary sdl dynamic : List String) (field : String) (owed built : Bool)
    (noSDL : field ∉ sdl) (noDynamic : field ∉ dynamic) :  -- Neither list declares this field for BM25.
    readField ordinary sdl dynamic field owed built = .missing := by
  simp [readField, noSDL, noDynamic]  -- Both membership tests fail regardless of debt.
end FulltextRead
