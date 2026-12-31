-- Rust: crates/engine/query/src/query_parse/ordering.rs parse_order_value, parse_order_from_json, parse_order_condition
-- Two books can tie on a publisher's year. The client orders by year first,
-- then rating. Supplying that order in a variable must keep every step and
-- tie-breaker, without turning a response alias into a relation.
namespace NestedOrderVariable -- the two ways of reading an order

inductive Key where                               -- one requested sort key
  | field (name : String) (descending : Bool)     -- a leaf names a field and direction
  | relation (name : String) (inner : Key)        -- a relation adds one hop
  | alias (inner : Key)                           -- an alias adds no hop

abbrev Condition := List String × Bool            -- ordered path and direction

def literal : Key → Condition                     -- read the literal from the inside out
  | .field name desc => ([name], desc)            -- start with the final field
  | .relation name k => (name :: (literal k).1, (literal k).2) -- prepend its parent
  | .alias k => literal k                         -- use the aliased key directly

def walk (parents : List String) : Key → Condition -- follow the parser from the outside in
  | .field name desc => (parents ++ [name], desc) -- finish the accumulated path
  | .relation name k => walk (parents ++ [name]) k -- remember this hop and continue
  | .alias k => walk parents k                    -- keep exactly the same parents

-- Following a key keeps the literal's full path and direction after any prefix.
theorem path (key : Key) (parents : List String) : -- allow any starting depth
    walk parents key = (parents ++ (literal key).1, (literal key).2) := by -- compare the two readings
  induction key generalizing parents with         -- each hop can lengthen the prefix
  | field => rfl                                  -- both add the same final name
  | relation name k ih => simp [walk, ih, literal] -- appending a hop now or later agrees
  | alias k ih => exact ih parents                -- an alias changes neither result

-- Parsing a list preserves both the primary key and all tie-breakers in order.
theorem precedence (keys : List Key) : keys.map (walk []) = keys.map literal := by -- compare whole lists
  have eq : walk [] = literal := by               -- first establish equality per key
    funext key                                    -- take an arbitrary key
    simp [path]                                   -- an empty prefix adds nothing
  rw [eq]                                         -- mapping equal functions agrees in every position

end NestedOrderVariable -- both representations give the same order
