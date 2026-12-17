/-!
# View query arguments survive storage and planning

The story, in plain words. A view stores the query it was created from. That
query can carry arguments at every level: a top-level order, limit, offset,
grouping or filter; arguments on a relation nested inside the query; and
arguments on an aggregate target inside that relation. When the view is added,
the node writes those arguments into the stored Go-shaped query. When the view
runs, the planner reads the stored query back and applies the arguments.

Who acts: the caller, who adds a view with arguments; the node, which stores
them; and the planner, which reconstructs the query from the stored form.

What must never happen:
* a stored argument is dropped on the way into the Go-shaped form;
* a nested relation or aggregate target loses its arguments when the view runs;
* the old behavior, which replaced missing arguments with empty defaults, is
  mistaken for preserving the caller's arguments.

Rust owner:
  - crates/engine/query/src/select_convert.rs select_to_go_json,
    order_by_to_go_json, filter_to_go_json, group_by_to_go_json
  - crates/engine/query/src/planner/view_builder.rs select_from_go_json,
    apply_select_arguments, requestable_from_go_json,
    aggregate_target_from_go_json, child_mapping_from_fields
  - crates/engine/query/src/plan/view.rs ViewSourceLimitsNode,
    apply_relation_limit
  - crates/engine/query/src/plan/aggregate/target_items.rs
    select_target_items, distinct_group_count
  - crates/foundation/schema/src/source.rs GoSelect, GoOptionalOrderBy,
    GoOrderBy, GoOrderCondition
-/

namespace ViewQueryArguments

-- The direction of one order condition.
inductive Direction where
  -- ascending order
  | asc
  -- descending order
  | desc
deriving DecidableEq

-- One order condition as the query mapper holds it.
structure OrderCondition where
  -- the field path being ordered
  fields : List String
  -- the direction of that ordering
  direction : Direction
deriving DecidableEq

-- The arguments a select carries in the Rust query mapper.
structure Args where
  -- a select filter, represented by its encoded conditions here
  filter : Option String
  -- a row limit
  limit : Option Nat
  -- a row offset
  offset : Nat
  -- an ordering
  order : List OrderCondition
  -- a grouping key list
  groupBy : List String
  -- an explicit document-ID list
  docIDs : List String
  -- an explicit content-ID list
  cids : List String
deriving DecidableEq

-- The same arguments in the Go-shaped query stored in a view definition.
structure WireArgs where
  -- the filter member
  filter : Option String
  -- the limit member
  limit : Option Nat
  -- the offset member
  offset : Nat
  -- the order-by member
  order : List OrderCondition
  -- the group-by member
  groupBy : List String
  -- the doc-ID member
  docIDs : List String
  -- the content-ID member
  cids : List String
deriving DecidableEq

-- Converting to the stored form. `drop` models the old writer: when true, it
-- writes empty defaults instead of the arguments the caller supplied.
def toWire (drop : Bool) (a : Args) : WireArgs :=
  -- the old writer loses arguments; the fixed writer copies each one
  if drop then
    { filter := none, limit := none, offset := 0, order := [],
      groupBy := [], docIDs := [], cids := [] }
  else
    { filter := a.filter, limit := a.limit, offset := a.offset, order := a.order,
      groupBy := a.groupBy, docIDs := a.docIDs, cids := a.cids }

-- Reading the stored Go-shaped form back into Rust mapper arguments.
def fromWire (w : WireArgs) : Args :=
  -- every stored member is read back as itself
  { filter := w.filter, limit := w.limit, offset := w.offset, order := w.order,
    groupBy := w.groupBy, docIDs := w.docIDs, cids := w.cids }

-- The fixed writer preserves every argument through a store-and-read cycle.
theorem args_round_trip (a : Args) : fromWire (toWire false a) = a := by
  -- both structures copy the same seven members
  cases a
  rfl

-- A non-default argument set that the old writer loses.
def lostArgs : Args :=
  -- one filter, limit, offset, order, group and ID pair
  { filter := some "rating = 2", limit := some 2, offset := 1,
    order := [{ fields := ["rating"], direction := Direction.asc }],
    groupBy := ["rating"], docIDs := ["doc"], cids := ["cid"] }

-- The old writer changes stored arguments; it does not merely canonicalize
-- fields that are already empty.
theorem neg_drop_arguments_loses : ∃ a, fromWire (toWire true a) ≠ a := by
  -- `lostArgs` has non-default values in every member
  refine ⟨lostArgs, ?_⟩
  -- after the old writer, the filter and other members are empty
  simp [toWire, fromWire, lostArgs]

-- One selection node: the path that names it and the arguments it carries.
structure Node where
  -- the selection path, such as [] for the root, ["books"] for a relation,
  -- and ["books", "SUM"] for an aggregate target
  path : List String
  -- the arguments at this path
  args : Args
deriving DecidableEq

-- The stored form of one selection node.
structure WireNode where
  -- the same path
  path : List String
  -- the arguments as stored in the Go-shaped query
  args : WireArgs
deriving DecidableEq

-- Write one node in the stored form.
def encodeNode (drop : Bool) (n : Node) : WireNode :=
  -- the path is unchanged; the arguments go through the wire conversion
  { path := n.path, args := toWire drop n.args }

-- Read one stored node back into the planner's form.
def decodeNode (n : WireNode) : Node :=
  -- the path is unchanged; the arguments are read back from the wire form
  { path := n.path, args := fromWire n.args }

-- Write every node of a query, including nested relation and aggregate paths.
def encodeQuery (drop : Bool) (q : List Node) : List WireNode :=
  -- each node is written independently, so nesting needs no special case
  q.map (encodeNode drop)

-- Read every stored node back for planning.
def decodeQuery (q : List WireNode) : List Node :=
  -- each stored node is read independently
  q.map decodeNode

-- One node round-trips when the writer preserves arguments.
theorem decode_encode_node (n : Node) : decodeNode (encodeNode false n) = n := by
  -- unpack the path and arguments, then use the argument round-trip
  cases n with
  | mk path args => simp [decodeNode, encodeNode, args_round_trip]

-- Encoding a list of nodes and decoding it returns the same list.
theorem decode_encode_list (q : List Node) :
    (q.map (encodeNode false)).map decodeNode = q := by
  -- induction over the nodes in the query
  induction q with
  -- an empty query stays empty
  | nil => rfl
  -- the first node round-trips, and so does the rest
  | cons head tail ih =>
    simp [decode_encode_node, ih]

-- Every selection node, including nested relation and aggregate paths,
-- round-trips through the stored query.
theorem query_round_trip (q : List Node) : decodeQuery (encodeQuery false q) = q := by
  -- unfold the stored query and apply the list round-trip
  simpa [encodeQuery, decodeQuery] using decode_encode_list q

-- The planner rebuilds the stored query with the same node equality.
def plan (q : List Node) : List Node :=
  -- plan reads the stored form just as `build_view_plan` does
  decodeQuery (encodeQuery false q)

-- Planning a view preserves every stored argument at every path.
theorem plan_preserves_arguments (q : List Node) : plan q = q := by
  -- apply the query round-trip directly
  exact query_round_trip q

-- A nested node present before planning remains present with the same args.
theorem nested_arguments_survive (q : List Node) (n : Node) (h : n ∈ q) :
    n ∈ plan q := by
  -- rewrite planning to the identity on nodes, then keep membership
  rw [plan_preserves_arguments]
  exact h

-- The old writer loses a nested selection node's arguments.
theorem neg_drop_nested_arguments_loses :
    decodeQuery (encodeQuery true
      [{ path := ["books", "SUM"], args := lostArgs }]) ≠
    [{ path := ["books", "SUM"], args := lostArgs }] := by
  -- evaluate the stored node and observe that its arguments became defaults
  simp [encodeQuery, decodeQuery, encodeNode, decodeNode, toWire, fromWire,
    lostArgs]

-- A stored offset/limit pair. A relation's `some 0` limit is unbounded; an
-- aggregate target's `some 0` keeps no items, matching the two Rust slices.
structure RowWindow where
  -- rows skipped before the limit
  offset : Nat
  -- maximum rows kept, when present
  limit : Option Nat

-- The rows an aggregate target reads after filter and order: drop the offset,
-- then take the limit (an explicit zero takes nothing).
def aggregateWindow (w : RowWindow) (rows : List Nat) : List Nat :=
  -- the slice starts after the offset and applies the target's limit
  let rest := rows.drop w.offset
  match w.limit with
  | none => rest
  | some n => rest.take n

-- The rows a relation selection renders: drop the offset, and treat an
-- explicit zero limit as unbounded just as `apply_relation_limit` does.
def relationWindow (w : RowWindow) (rows : List Nat) : List Nat :=
  -- the slice starts after the offset and applies the relation's limit
  let rest := rows.drop w.offset
  match w.limit with
  | none => rest
  | some 0 => rest
  | some n => rest.take n

-- Promise: an aggregate target slice never reorders or invents rows.
theorem aggregate_window_sublist (w : RowWindow) (rows : List Nat) :
    (aggregateWindow w rows).Sublist rows := by
  -- both branches are a take after a drop
  unfold aggregateWindow
  cases w.limit with
  | none => exact List.drop_sublist w.offset rows
  | some n => exact (List.take_sublist n _).trans (List.drop_sublist w.offset rows)

-- Promise: a relation slice never reorders or invents rows.
theorem relation_window_sublist (w : RowWindow) (rows : List Nat) :
    (relationWindow w rows).Sublist rows := by
  -- zero limit keeps the dropped suffix; every other branch is a take after a drop
  unfold relationWindow
  cases w.limit with
  | none => exact List.drop_sublist w.offset rows
  | some n =>
    cases n with
    | zero => exact List.drop_sublist w.offset rows
    | succ n =>
      exact (List.take_sublist (n + 1) _).trans (List.drop_sublist w.offset rows)

end ViewQueryArguments
