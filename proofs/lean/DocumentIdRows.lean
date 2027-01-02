/-!
A client requests IDs from a document mutation or a REST page. Every row must supply a string ID.
A bad row must never disappear into a shorter success or become a not-found answer.
Keep order, duplicates and empty lists, and never conceal an explicit query error.

Rust: crates/engine/query/src/documents/response.rs
`doc_ids`, `one`
Rust: crates/engine/query/src/documents/mod.rs
`take_row_ids`
Rust: crates/engine/query/src/rest/operations.rs
`extract_doc_ids`
-/
namespace DocumentIdRows -- A client requests IDs from a document mutation or a REST page. Every row must supply a string ID.

def collect : List (Option Nat) → Option (List Nat) -- Numbers label strings; none marks an unreadable row.
  | [] => some [] -- An empty array is a valid result.
  | none :: _ => none -- An invalid row prevents any list from escaping.
  | some id :: rest => (collect rest).map (id :: ·) -- Keep the row only if every other row succeeds.

-- A list of valid IDs comes back unchanged, including all repetitions.
theorem ordered (ids : List Nat) : collect (ids.map some) = some ids := by -- Allow any length and order.
  induction ids with -- Start at an empty reply and add one row at a time.
  | nil => rfl -- Both empty lists succeed.
  | cons id tail ih => simp [collect, ih] -- Prepending the next ID keeps its position.

-- An unreadable member anywhere invalidates the entire answer.
theorem malformed (before after : List (Option Nat)) : -- Neither side of the bad row is constrained.
    collect (before ++ none :: after) = none := by -- Never return just the good prefix or suffix.
  induction before with -- Peel off each row before the malformed one.
  | nil => rfl -- The first bad row causes an immediate refusal.
  | cons row tail ih => cases row <;> simp [collect, ih] -- Bad prefixes also fail; good ones propagate the refusal.

def answer (refused : Bool) (rows : List (Option Nat)) : Option (Option (List Nat)) := -- Keep query and decoding failures distinct.
  if refused then none else some (collect rows) -- Inspect rows only for accepted requests.

-- A query refusal takes priority even when data is present and malformed.
theorem priority (rows : List (Option Nat)) : answer true rows = none := by -- Check every possible partial reply.
  rfl -- The refusal does not depend on any member.

end DocumentIdRows -- Every valid ID is preserved; malformed data cannot hide a query refusal.
