/-!
A librarian wants at most one post per author. Asking for an index on `author`
should find the same clashes as one on `_authorID`, even between two posts
already on the shelf. A post without an author should not claim the only slot
for other unsigned posts. A link stored on another collection is different:
this collection cannot offer the index at all.
Rust: crates/database/db/src/index/ordered.rs resolve_column, resolve_ordered_fields;
crates/database/db/src/index/manager/value_extraction.rs IndexManager::index_input;
crates/database/db/src/index/duplicate.rs refuse_duplicate_index.
-/
namespace OrderedRelationKeys

-- The alternatives describe the schema, not the current document's values.
inductive Column where
  | scalar (name : String) -- A column unrelated to the join.
  | object (name : String) (primary single stored : Bool) -- A joined object.
  | foreignKey (name : String) (stored : Bool) -- An explicit ID column.
  | missing -- No field of this name exists.

-- Only a single, primary relation with a physical ID has a local key.
def storedName : Column → Option String
  | .scalar name => some name -- Ordinary columns do not move.
  | .object name true true true => some ("_" ++ name ++ "ID") -- Follow the alias.
  | .foreignKey name true => some name -- Never add a second prefix.
  | _ => none -- Refuse the whole request, not just one term.

-- Each list element carries its descending flag along with its name.
def resolve : List (Column × Bool) → Option (List (String × Bool))
  | [] => some [] -- All columns were accounted for.
  | (field, dir) :: rest => do -- Resolve one term at a time, from the left.
    let name ← storedName field -- Failure here stops the entire operation.
    let tail ← resolve rest -- A bad later column also stops the operation.
    return (name, dir) :: tail -- Preserve order and direction.

-- A prefix cannot hide either a bad column or an equivalent spelling.
theorem prefix_congruence (p left right : List (Column × Bool)) -- Start with any shared prefix.
    (same : resolve left = resolve right) : -- The two trailing definitions agree.
    resolve (p ++ left) = resolve (p ++ right) := by -- Prepend the same columns to both.
  induction p with -- Remove the prefix one column at a time.
  | nil => exact same -- No earlier column remains.
  | cons h t ih => -- The remainder already agrees.
    cases h -- Split the name from its direction.
    simp only [List.cons_append, resolve, ih] -- The first column is identical.

-- Replacing an alias anywhere in a compound definition preserves its physical key.
theorem alias_equivalent (p s : List (Column × Bool)) (n : String) (d : Bool) : -- Keep both neighbors and the direction fixed.
    resolve (p ++ (.object n true true true, d) :: s) = -- Ask for the primary object.
    resolve (p ++ (.foreignKey ("_" ++ n ++ "ID") true, d) :: s) := by -- Or ask for its ID.
  apply prefix_congruence -- Only the changed column needs checking.
  rfl -- Both produce the same pair before the same suffix.

-- A missing backing field, a reverse edge or an array cannot supply a key.
theorem no_virtual_keys (n : String) (a b : Bool) : -- Vary the remaining flags independently.
    storedName (.object n false a b) = none ∧ storedName (.object n a false b) = none ∧ -- Reverse or many.
    storedName (.object n a b false) = none ∧ storedName (.foreignKey n false) = none := by -- Missing ID.
  cases a <;> cases b <;> simp [storedName] -- All four settings of the other two flags.

-- A bad column at any position blocks publication of the entire index.
theorem refusal (p s : List (Column × Bool)) (c : Column) (d : Bool) -- A bad term can be first, last or in the middle.
    (bad : storedName c = none) : resolve (p ++ (c, d) :: s) = none := by -- Neither neighbor helps.
  induction p with -- Approach the bad term from the start of the list.
  | nil => simp [resolve, bad] -- We have reached the unavailable column.
  | cons h t ih => -- The suffix already fails.
    obtain ⟨field, dir⟩ := h -- Examine the preceding column.
    cases key : storedName field <;> simp [resolve, key, ih] -- Neither result can save it.

-- Null IDs get a per-document suffix. Populated IDs never get one.
def term (doc : Nat) (id : Option String) : Option String × Option Nat :=
  (id, if id.isSome then none else some doc) -- Disambiguate null by the post number.

-- Two populated references collide exactly when they reference the same ID.
theorem populated (a b : Nat) (x y : String) : -- Compare two posts that each have an author.
    term a (some x) = term b (some y) ↔ x = y := by -- Only author identity matters.
  simp [term] -- The document numbers have disappeared.

-- Two missing references on different posts do not collide.
theorem absent (a b : Nat) (different : a ≠ b) : term a none ≠ term b none := by -- Neither post has an author.
  simp [term, different] -- The suffix distinguishes the posts.

end OrderedRelationKeys
