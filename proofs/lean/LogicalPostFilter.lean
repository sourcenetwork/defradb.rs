/-!
A user asks for post IDs but filters authors by post title. The planner can
hide unselected fields or alias an ID to title. It must never lose matching
parents, apply negation to individual posts, drop nonmatching siblings,
or expose a title that the user did not select.

Rust: crates/engine/query/src/planner/joins/selection_join.rs
`Planner::apply_selection_relation_join`
Rust: crates/engine/query/src/planner/joins/child_mapping.rs
`retain_root_filter_inputs`
-/
namespace LogicalPostFilter -- Test the complete relation before projecting it.
abbrev Post := Nat × Bool                     -- ID and whether the title matches

def evaluate (negate : Bool) (posts : List Post) : Bool := -- Determine membership before projecting any posts.
  (posts.any Prod.snd) != negate               -- positive existence or its negation

def narrow (negate : Bool) (posts : List Post) : Option (List Nat) := -- Display IDs only for accepted users.
  if evaluate negate posts then some (posts.map Prod.fst) else none -- only selected IDs

-- Dropping titles after filtering keeps the same set of users.
theorem membership (negate : Bool) (posts : List Post) : -- A narrower display cannot change the user set.
    (narrow negate posts).isSome = evaluate negate posts := by -- The result exists exactly for matching users.
  unfold narrow                               -- decide on complete rows
  cases evaluate negate posts <;> rfl           -- projection does not affect membership

-- A matching post selects its parent without hiding the other post.
theorem mixed (i j : Nat) : -- One user has both a miss and a hit.
    narrow true [(i,false),(j,true)] = none ∧ -- NOT rejects the parent, not just the matching post.
    narrow false [(i,false),(j,true)] = some [i,j] := by -- A positive match keeps both posts.
  exact ⟨rfl, rfl⟩                            -- a matching sibling rejects NOT but hides no other post

-- Negating a match on an empty relation accepts the parent.
theorem absent : narrow true [] = some [] := by -- NOT also includes a user with no posts.
  rfl                                         -- no match, including an empty relation

end LogicalPostFilter -- Project only the fields selected by the user.
