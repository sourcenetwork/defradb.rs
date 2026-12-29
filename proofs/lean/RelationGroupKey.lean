-- Two authors named Sam can write books in the same genre. Asking for
-- their names must not merge their books, and hiding the names must not
-- change the answer. A book with no author belongs to the null group.
-- Grouping an author by a whole list of books, in contrast, is invalid.
-- Rust: crates/engine/query/src/mapper/types.rs resolved_fields
-- Rust: crates/engine/query/src/runner/plan.rs build_mapping, build_plan
-- Rust: crates/engine/query/src/planner/builder/groupby.rs apply_groupby_ordering_limit
namespace RelationGroupKey -- Reason about values before key encoding.

inductive Field where -- A grouping clause can use either name for a to-one link.
  | author | authorId | genre | published -- Published is the opposite, many-valued side.

inductive Slot where -- Only physical fields supply key values.
  | id | genre -- A joined author's displayed name is not a key slot.

def resolve : List Field → Option (List Slot) -- Failure means the clause is invalid.
  | [] => some [] -- An empty key has no components.
  | .author :: fs | .authorId :: fs => (resolve fs).map (.id :: ·) -- Resolve both spellings to the ID.
  | .genre :: fs => (resolve fs).map (.genre :: ·) -- Keep the scalar in its original position.
  | .published :: _ => none -- Reject lists even when a scalar is also grouped.

theorem spelling (before after : List Field) : -- Change one field anywhere in a multipart key.
    resolve (before ++ .author :: after) = resolve (before ++ .authorId :: after) := by -- The same plan results.
  induction before with -- Peel off the unchanged prefix.
  | nil => rfl -- At the changed position the resolver uses the same branch.
  | cons f fs ih => cases f <;> simp [resolve, ih] -- Each earlier slot preserves equality.

theorem reject_many (before after : List Field) : -- A list in any position invalidates the clause.
    resolve (before ++ .published :: after) = none := by -- No partial key is returned.
  induction before with -- Failure must reach the beginning of the clause.
  | nil => rfl -- The list field is first.
  | cons f fs ih => cases f <;> simp [resolve, ih] -- Prepending a field cannot fix an invalid tail.

structure Book where -- Separate the link from the projection supplied by a join.
  authorId : Option Nat -- None describes an unlinked book.
  genre : Nat -- A second key can split an author's books.
  displayed : Option String -- The display name may be shared or hidden.

def read (b : Book) : Slot → Option Nat -- Fetch each requested key component.
  | .id => b.authorId -- Do not compare the displayed names.
  | .genre => some b.genre -- Keep the scalar key as well.

def key (fields : List Field) (b : Book) := -- Read only after the entire clause resolves.
  (resolve fields).map (fun slots => slots.map (read b)) -- Distinguish null components from invalid clauses.

theorem projection (fields : List Field) (b : Book) (name : Option String) : -- Change the display only.
    key fields { b with displayed := name } = key fields b := by -- Every valid tuple and every error is preserved.
  have h : read { b with displayed := name } = read b := by -- Individual slots ignore the projection.
    funext s -- Consider each slot in turn.
    cases s <;> rfl -- Neither physical field changed.
  simp [key, h] -- Map equal readers over the resolved slots.

theorem membership (a b : Book) : -- Same display names alone do not suffice to merge groups.
    key [.author, .genre] a = key [.authorId, .genre] b ↔ -- Compare both spellings across two rows.
    a.authorId = b.authorId ∧ a.genre = b.genre := by -- Include the null group and the scalar partition.
  simp [key, resolve, read] -- Tuple equality compares each component, not the projection.
end RelationGroupKey -- End of the ordinary group laws.
