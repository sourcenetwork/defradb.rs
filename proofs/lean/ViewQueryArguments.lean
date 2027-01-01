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
* the old behavior is mistaken for preserving the caller's arguments: the old
  select writer kept a select's filter, limit and offset but wrote its order,
  grouping and IDs as empty, and the old aggregate-target writer wrote every
  target argument as empty.

Rust owner:
  - crates/engine/query/src/select_convert.rs select_to_go_json, target_json,
    order_json, filter_json, group_json
  - crates/engine/query/src/select_decode.rs select_from_go_json,
    requestable_from_json, target_from_json
  - crates/engine/query/src/planner/view_builder.rs child_mapping_from_fields
  - crates/engine/query/src/runner/query/relation_rows.rs limit_relations, and
    crates/engine/query/src/runner/query/nested.rs apply_relation_limits
  - crates/engine/query/src/plan/aggregate/target_items.rs
    select_target_items, distinct_group_count
  - crates/foundation/schema/src/source.rs GoSelect, GoOrderBy,
    GoOrderCondition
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

-- Which writer produces the stored form: the fixed writer, or one of the two
-- old writers, which lost different arguments.
inductive Writer where
  -- the fixed writer, which copies every argument
  | fixed
  -- the old select writer: kept the filter, limit and offset, and wrote empty
  -- order, grouping, doc-ID and content-ID members
  | oldSelect
  -- the old aggregate-target writer: wrote every argument as empty
  | oldTarget
deriving DecidableEq

-- Converting to the stored form with the given writer.
def toWire (writer : Writer) (a : Args) : WireArgs :=
  -- pick what each writer copies
  match writer with
  -- the fixed writer copies each member
  | .fixed =>
    { filter := a.filter, limit := a.limit, offset := a.offset, order := a.order,
      groupBy := a.groupBy, docIDs := a.docIDs, cids := a.cids }
  -- the old select writer keeps the window and filter, drops the rest
  | .oldSelect =>
    { filter := a.filter, limit := a.limit, offset := a.offset, order := [],
      groupBy := [], docIDs := [], cids := [] }
  -- the old target writer drops everything
  | .oldTarget =>
    { filter := none, limit := none, offset := 0, order := [],
      groupBy := [], docIDs := [], cids := [] }

-- Reading the stored Go-shaped form back into Rust mapper arguments.
def fromWire (w : WireArgs) : Args :=
  -- every stored member is read back as itself
  { filter := w.filter, limit := w.limit, offset := w.offset, order := w.order,
    groupBy := w.groupBy, docIDs := w.docIDs, cids := w.cids }

-- The fixed writer preserves every argument through a store-and-read cycle.
theorem args_round_trip (a : Args) : fromWire (toWire .fixed a) = a := by
  -- both structures copy the same seven members
  cases a
  rfl

-- A select whose only argument is an order, which the old select writer lost.
def orderedSelect : Args :=
  -- one ascending order condition and nothing else
  { filter := none, limit := none, offset := 0,
    order := [{ fields := ["rating"], direction := Direction.asc }],
    groupBy := [], docIDs := [], cids := [] }

-- The old select writer loses a select's order.
theorem neg_old_select_loses_order :
    fromWire (toWire .oldSelect orderedSelect) ≠ orderedSelect := by
  -- the stored order is empty, the original is not
  simp [toWire, fromWire, orderedSelect]

-- A select whose only argument is a limit. The old select writer kept it, so
-- a limit alone is not evidence of the old bug.
def limitedSelect (n : Nat) : Args :=
  -- a limit of `n` and nothing else
  { filter := none, limit := some n, offset := 0, order := [],
    groupBy := [], docIDs := [], cids := [] }

-- The old select writer copies a select's limit into the stored form.
theorem old_select_keeps_limit (n : Nat) :
    (toWire .oldSelect (limitedSelect n)).limit = some n := by
  -- the old select writer copies the limit member
  rfl

-- An aggregate target whose only argument is a limit.
def limitedTarget : Args :=
  -- a limit of two and nothing else
  { filter := none, limit := some 2, offset := 0, order := [],
    groupBy := [], docIDs := [], cids := [] }

-- The old aggregate-target writer loses even a target's limit.
theorem neg_old_target_loses_limit :
    fromWire (toWire .oldTarget limitedTarget) ≠ limitedTarget := by
  -- the stored limit is empty, the original is two
  simp [toWire, fromWire, limitedTarget]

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
def encodeNode (writer : Writer) (n : Node) : WireNode :=
  -- the path is unchanged; the arguments go through the wire conversion
  { path := n.path, args := toWire writer n.args }

-- Read one stored node back into the planner's form.
def decodeNode (n : WireNode) : Node :=
  -- the path is unchanged; the arguments are read back from the wire form
  { path := n.path, args := fromWire n.args }

-- Write every node of a query, including nested relation and aggregate paths.
def encodeQuery (writer : Writer) (q : List Node) : List WireNode :=
  -- each node is written independently, so nesting needs no special case
  q.map (encodeNode writer)

-- Read every stored node back for planning.
def decodeQuery (q : List WireNode) : List Node :=
  -- each stored node is read independently
  q.map decodeNode

-- One node round-trips when the writer preserves arguments.
theorem decode_encode_node (n : Node) : decodeNode (encodeNode .fixed n) = n := by
  -- unpack the path and arguments, then use the argument round-trip
  cases n with
  | mk path args => simp [decodeNode, encodeNode, args_round_trip]

-- Encoding a list of nodes and decoding it returns the same list.
theorem decode_encode_list (q : List Node) :
    (q.map (encodeNode .fixed)).map decodeNode = q := by
  -- induction over the nodes in the query
  induction q with
  -- an empty query stays empty
  | nil => rfl
  -- the first node round-trips, and so does the rest
  | cons head tail ih =>
    simp [decode_encode_node, ih]

-- Every selection node, including nested relation and aggregate paths,
-- round-trips through the stored query.
theorem query_round_trip (q : List Node) : decodeQuery (encodeQuery .fixed q) = q := by
  -- unfold the stored query and apply the list round-trip
  simpa [encodeQuery, decodeQuery] using decode_encode_list q

-- The planner rebuilds the stored query with the same node equality.
def plan (q : List Node) : List Node :=
  -- plan reads the stored form just as `build_view_plan` does
  decodeQuery (encodeQuery .fixed q)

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

-- The old target writer loses a nested aggregate target's arguments.
theorem neg_drop_nested_arguments_loses :
    decodeQuery (encodeQuery .oldTarget
      [{ path := ["books", "SUM"], args := limitedTarget }]) ≠
    [{ path := ["books", "SUM"], args := limitedTarget }] := by
  -- evaluate the stored node and observe that its arguments became defaults
  simp [encodeQuery, decodeQuery, encodeNode, decodeNode, toWire, fromWire,
    limitedTarget]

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
-- explicit zero limit as unbounded just as `apply_relation_limits` does.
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
