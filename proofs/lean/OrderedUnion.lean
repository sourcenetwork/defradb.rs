/-!
The planner can read one ordered scan or combine two scans. A later branch
can contain the smallest or largest age. The planner must never treat the
order within each branch as the order of the union when choosing a page.

Rust owner: crates/engine/query/src/planner/builder/mod.rs
`plan_with_index_info`.
Rust owner: crates/engine/query/src/planner/builder/index_methods.rs
`is_merged`, `try_select_index`.
-/
namespace OrderedUnion

-- Joining indexes for ages 55 and 19 emits the branches in the order in
-- which they were asked for. Neither branch can promise that order for the
-- other one. Sort their union before taking the first row.
def orderedPrefix (union : Bool) (matched : Nat) : Nat :=
  if union then 0 else matched             -- only a single scan lends its prefix

-- A union cannot promise even the first order column.
theorem noPrefix (matched : Nat) : orderedPrefix true matched = 0 := by
  rfl                                       -- independent of the physical key

-- A scan of a single index keeps every column it can supply.
theorem keepPrefix (matched : Nat) : orderedPrefix false matched = matched := by
  rfl                                       -- a single scan retains its fast path

def first (desc : Bool) (a b : Nat) :=
  if desc then max a b else min a b         -- top one after ordering both branches

-- Whichever branch ran first, the requested order picks the same winner.
theorem swap (desc : Bool) (a b : Nat) : first desc a b = first desc b a := by
  cases desc                                -- prove both requested directions
  · exact Nat.min_comm a b                  -- ascending keeps the smaller age
  · exact Nat.max_comm a b                  -- descending keeps the larger age

end OrderedUnion
