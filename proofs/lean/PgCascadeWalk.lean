/-!
A delete may find the same child through several parents, or even lead
back to itself. Write each new request at the end of a list. This keeps
the user's delete first and gives every child at most one turn.
Each natural number identifies one table, column and typed key. Several
such logical requests can share a single `_in` filter. A
missing key gives no request, unlike a key containing the text "null".
Rust: crates/database/pg-compat/src/handler/cascade.rs
`CascadePlan::schedule`, `cascade_children`.
-/
namespace PgCascadeWalk

-- A familiar request leaves the list alone; a new one goes at the end.
def schedule (seen : List Nat) (edge : Nat) :=
  if edge ∈ seen then seen else seen ++ [edge]

-- Only an actual key can supply a child request.
def follow (seen : List Nat) (key : Option Nat) :=
  match key with
  | none => seen -- A null reference is not a text key.
  | some edge => schedule seen edge -- Include the complete child selection.

-- A null reference leaves all requests, including the user's, untouched.
theorem skip_null (seen : List Nat) : follow seen none = seen := by
  rfl -- No request was made.

-- A non-null reference always reaches the list, even if a sibling got there first.
theorem follows_key (seen : List Nat) (edge : Nat) :
    edge ∈ follow seen (some edge) := by
  by_cases h : edge ∈ seen <;> simp [follow, schedule, h] -- Present already or appended last.

-- Following a link back to a request already on the list changes nothing.
theorem repeated (seen : List Nat) (edge : Nat) (h : edge ∈ seen) :
    schedule seen edge = seen := by
  simp [schedule, h] -- A shared descendant and a back edge both stop here.

-- Scheduling one request cannot introduce the first duplicate.
theorem unique (seen : List Nat) (edge : Nat) (h : seen.Nodup) :
    (schedule seen edge).Nodup := by
  by_cases he : edge ∈ seen -- Has this request already been scheduled?
  · simp [schedule, he, h] -- No new visit.
  · simp only [schedule, if_neg he] -- The request is new, so append it.
    induction seen with -- Check the old list one entry at a time.
    | nil => simp -- A one-entry list cannot repeat.
    | cons x xs ih => -- Separate the first entry from the rest.
      simp only [List.mem_cons, not_or] at he -- Neither part contains the new entry.
      rw [List.nodup_cons] at h -- The old first entry was absent from the rest.
      rw [List.cons_append, List.nodup_cons] -- Check that this remains true.
      exact ⟨by simp [h.1, Ne.symm he.1], ih h.2 he.2⟩ -- The first stays unique and so does the rest.

-- Whether the child is new or familiar, the user's request remains first.
theorem preserves_root (root edge : Nat) (tail : List Nat) :
    (schedule (root :: tail) edge).head? = some root := by
  unfold schedule -- Show the choice between keeping the list and appending.
  split <;> rfl -- Later predicates never precede the original delete.

end PgCascadeWalk
