/-!
# A view's input scope: the lens's, the query's, and the one input group

The story. A view runs a query, then a lens. Either stage can make one output
depend on more than one source document. The lens says how far its state
reaches, module by module (`Single`, `Fn` or `All`); the database works out
how far the query reaches from its shape. The two combine into one kind of
input group per view, and a change to any member of a group reruns the
whole group.

Who acts: the database, when a view is created or its definition received.
What can happen: any pipeline of lens modules, each declaring any scope, and
any query shape. What must never happen: a pipeline or a query gets no scope,
or two scopes, or a group smaller than what some module's state spans.

We prove:

* the pipeline's net scope follows the design's four-row table, every row at
  once (`net_all_single`, `net_any_all`, `net_first_fn`, `net_other_fn`), and
  every pipeline falls under a row (`rows_cover`), so the table is total and
  its rows never disagree;
* the net scope is a fold of an associative step with the empty pipeline as
  identity (`seq_assoc`, `net_append`), `All` absorbs (`seq_all_left`,
  `seq_all_right`), and order matters (`net_order_matters`): `Fn` then
  `Single` is `Fn`, `Single` then `Fn` is `All`;
* the query's scope is a function of its shape, by the design's table
  (`derive_*`);
* the shape is read from the query's syntax alone, which cannot always tell a
  field of the root document from another document's. A query that reads
  another document is never `Single` (`reads_other_not_single`), because every
  syntax another document can be read through is taken as reading one. The
  price: some queries that read only the root are not `Single` either
  (`foreign_key_not_single`), and no reading of the syntax could avoid it
  (`no_reading_tells_them_apart`). RED witness
  `red_id_taken_as_own_is_single`: taking a relation's ID field as the root's
  own makes a query that reads another document `Single`;
* the combined group kind is `all` exactly when either stage is `All`
  (`combine_all_iff`), and otherwise follows the design's 2-by-2 table
  (`combine_table`);
* a group's members are the union of the inputs of its outputs: each output's
  inputs are members of its group (`members_pin`), a coarser grouping's group
  is the union of the finer groups it merges (`coarsen_union`), and the `All`
  group holds every input of every output (`all_holds_every_input`);
* a grouping that keeps together what each module's state spans keeps together
  what their union spans, chained (`sound_union`, `sound_chain`), while the
  concatenation of two modules' grouping IDs does not (`concat_splits`).

The Rust this models. Existing: the lens node that runs a view's lens,
`crates/engine/query/src/plan/lens_node.rs` (`LensNode`), and the `groupBy`
key, `crates/engine/query/src/plan/groupby/node.rs` (`generate_key`). The
lens half (#4695): `crates/foundation/lens/src/shared_state.rs`
(`SharedState`, `Net` and `seq` as here, `net_shared_state` as `netScope`,
`pipeline_scope`), and the `shared_state` export read in
`crates/foundation/lens/src/engine/call/declare.rs` (`declare`). The view's
scope (#4698), from its definition alone: `Shape`, `Query` and `derive` are
`QueryShape`, `QueryScope` and `QueryShape::scope` in
`crates/database/views/src/grouping/query_shape.rs`, which reads the shape
(`QueryShape::of`) from the select the definition stores, `order`, `groupBy`
and every aggregate target included, as `AddView` writes it
(`crates/engine/query/src/select_convert.rs`, `select_to_go_json`, in Go's
member order by `crates/foundation/schema/src/source.rs`,
`query_select_json_bytes`); `Form` is what that code tells apart in it
(`QueryShape::visit`, `filter_reads_relation` and `is_relation_id`) and
`shapeOf` is the shape it reads from them; `Kind` and `combine` are `ViewScope`
and `combine` in
`crates/database/views/src/grouping/mod.rs`, and `viewKind` is `scope_of`
there. The lens's net scope is read by `lens_scope` and checked at `AddView`
by `check_view_lenses` (`crates/database/views/src/grouping/lens_scope.rs`),
which `DB::check_view_lens_scopes` runs in the view's transaction
(`crates/database/db/src/view/lens_scope.rs`), and on a definition received
from a peer by `read_received_view` (the same file), which
`crates/surfaces/p2p-adapter/src/transport_version_syncer.rs`
(`read_received_view_scope`) calls once the lens is local. `Kind` maps to
the input group header's `GroupKind` (owned by the block model,
`ViewBlockEncoding.lean`), whose `Collection` is `all` here and in `ViewScope`:
the header keys the whole view's one group by the view's collection ID.
-/

namespace ViewInputScope

/-! ## The lens: declared, module by module -/

/-- What one lens module declares through its `shared_state` export. -/
inductive Module where
  -- State spans every output document of the view (also: no export).
  | all
  -- State spans one query output and what it produces.
  | single
  -- State spans the outputs sharing one grouping ID.
  | fn
  deriving DecidableEq, Repr

/-- A pipeline's net scope while it is being worked out. `none` is the empty
    pipeline, which leaves the scope to the modules around it. -/
inductive Net where
  -- No modules yet.
  | none
  -- Every module so far is `Single`.
  | single
  -- The first module is `Fn`, every later one `Single`.
  | fn
  -- Anything else: refreshed in full.
  | all
  deriving DecidableEq, Repr

/-- A single module seen as a pipeline of one. -/
def ofModule : Module → Net
  -- Each declaration is its own net scope.
  | .all => .all
  | .single => .single
  | .fn => .fn

/-- Run pipeline `p`, then pipeline `q`: the net scope of the two together. -/
def seq : Net → Net → Net
  -- An empty pipeline changes nothing, on either side.
  | .none, x => x
  | x, .none => x
  -- `All` anywhere makes the whole `All`.
  | .all, _ => .all
  | _, .all => .all
  -- `Single` after `Single` stays `Single`.
  | .single, .single => .single
  -- `Single` after a first-module `Fn` keeps it `Fn`.
  | .fn, .single => .fn
  -- `Fn` after another module, or a second `Fn`, is `All`.
  | .single, .fn => .all
  | .fn, .fn => .all

/-- The pipeline's net scope: its modules, combined in order. -/
def net (mods : List Module) : Net := (mods.map ofModule).foldr seq .none

/-- What the rest of the design uses: an empty pipeline (no lens) is `Single`. -/
def toModule : Net → Module
  -- No lens: each query output is on its own.
  | .none => .single
  | .single => .single
  | .fn => .fn
  | .all => .all

/-- The pipeline's net `SharedState`. -/
def netScope (mods : List Module) : Module := toModule (net mods)

/-- The step is associative, so a pipeline's scope does not depend on how its
    modules are grouped. -/
theorem seq_assoc (a b c : Net) : seq (seq a b) c = seq a (seq b c) := by
  -- Check all 64 cases.
  cases a <;> cases b <;> cases c <;> rfl

/-- The empty pipeline is the identity on the left. -/
theorem seq_none_left (a : Net) : seq .none a = a := by
  -- Check each case.
  cases a <;> rfl

/-- The empty pipeline is the identity on the right. -/
theorem seq_none_right (a : Net) : seq a .none = a := by
  -- Check each case.
  cases a <;> rfl

/-- **`All` absorbs, on the left.** -/
theorem seq_all_left (a : Net) : seq .all a = .all := by
  -- Check each case.
  cases a <;> rfl

/-- **`All` absorbs, on the right.** -/
theorem seq_all_right (a : Net) : seq a .all = .all := by
  -- Check each case.
  cases a <;> rfl

/-- Two pipelines run one after the other combine their net scopes. -/
theorem net_append (p q : List Module) : net (p ++ q) = seq (net p) (net q) := by
  -- Walk through `p`, one module at a time.
  induction p with
  | nil =>
    -- Nothing before `q`: the empty pipeline is the identity.
    exact (seq_none_left _).symm
  | cons m p ih =>
    -- One module, then the rest of `p`, then `q`: regroup.
    show seq (ofModule m) (net (p ++ q)) = seq (seq (ofModule m) (net p)) (net q)
    rw [ih, seq_assoc]

/-- **Order matters.** `Fn` then `Single` is `Fn`; `Single` then `Fn` is `All`. -/
theorem net_order_matters :
    netScope [.fn, .single] = .fn ∧ netScope [.single, .fn] = .all := by
  -- Both are computed.
  decide

/-- If some module is not `Single`, the net scope is `Fn` or `All`. -/
theorem net_not_single : ∀ mods : List Module, (∃ m ∈ mods, m ≠ .single) →
    net mods = .fn ∨ net mods = .all
  -- No modules: no such module.
  | [], ⟨_, hm, _⟩ => absurd hm (by simp)
  -- Look at the first module.
  | m :: rest, ⟨w, hw, hne⟩ => by
    -- The net scope is the first module's step onto the rest's.
    show seq (ofModule m) (net rest) = .fn ∨ seq (ofModule m) (net rest) = .all
    cases m with
    | all => exact Or.inr (seq_all_left _)
    | fn => cases net rest <;> decide
    | single =>
      -- The module that is not `Single` is in the rest.
      have hr : ∃ m ∈ rest, m ≠ .single := by
        rcases List.mem_cons.mp hw with e | e
        · exact absurd e hne
        · exact ⟨w, e, hne⟩
      rcases net_not_single rest hr with h | h <;> rw [h] <;> decide

/-- If every module is `Single`, the net scope is the empty one or `Single`. -/
theorem net_singles : ∀ mods : List Module, (∀ m ∈ mods, m = .single) →
    net mods = .none ∨ net mods = .single
  -- No modules: the empty scope.
  | [], _ => Or.inl rfl
  -- A `Single` module onto a rest of `Single`s.
  | m :: rest, h => by
    show seq (ofModule m) (net rest) = .none ∨ seq (ofModule m) (net rest) = .single
    have hm : m = .single := h m (by simp)
    have hr := net_singles rest (fun x hx => h x (List.mem_cons.mpr (Or.inr hx)))
    subst hm
    rcases hr with e | e <;> rw [e] <;> decide

/-- **Row 1.** Every module `Single` (or no module at all): `Single`. -/
theorem net_all_single (mods : List Module) (h : ∀ m ∈ mods, m = .single) :
    netScope mods = .single := by
  -- The net is empty or `Single`, and both read as `Single`.
  unfold netScope
  rcases net_singles mods h with e | e <;> rw [e] <;> rfl

/-- **Row 2.** Any module `All`: `All`. -/
theorem net_any_all : ∀ mods : List Module, .all ∈ mods → netScope mods = .all
  -- No modules: no `All` among them.
  | [], h => absurd h (by simp)
  -- The `All` module is first, or in the rest.
  | m :: rest, h => by
    unfold netScope
    show toModule (seq (ofModule m) (net rest)) = .all
    rcases List.mem_cons.mp h with e | e
    · subst e
      rw [show ofModule .all = .all from rfl, seq_all_left] <;> rfl
    · have r := net_any_all rest e
      unfold netScope at r
      -- The rest's net is `All`, since only `All` reads as `All`.
      have ra : net rest = .all := by
        cases hr : net rest <;> rw [hr] at r <;> first | rfl | exact absurd r (by decide)
      rw [ra, seq_all_right] <;> rfl

/-- **Row 3.** The first module `Fn`, every other `Single`: `Fn`. -/
theorem net_first_fn (rest : List Module) (h : ∀ m ∈ rest, m = .single) :
    netScope (.fn :: rest) = .fn := by
  -- `Fn` onto an empty or `Single` rest stays `Fn`.
  unfold netScope
  show toModule (seq .fn (net rest)) = .fn
  rcases net_singles rest h with e | e <;> rw [e] <;> rfl

/-- The shape of row 3: a first module `Fn` and every other `Single`. -/
def FirstFn (mods : List Module) : Prop := ∃ rest, mods = .fn :: rest ∧ ∀ m ∈ rest, m = .single

/-- **Row 4.** Any other mix with `Fn` (two or more `Fn`, or one after another
    module): `All`. -/
theorem net_other_fn (mods : List Module) (hf : .fn ∈ mods) (hn : ¬ FirstFn mods) :
    netScope mods = .all := by
  -- Look at the first module.
  cases mods with
  | nil => exact absurd hf (by simp)
  | cons m rest =>
    unfold netScope
    show toModule (seq (ofModule m) (net rest)) = .all
    cases m with
    | all => rw [show ofModule .all = .all from rfl, seq_all_left] <;> rfl
    | fn =>
      -- Some later module is not `Single`, or row 3 would apply.
      have hr : ∃ m ∈ rest, m ≠ .single := by
        apply Classical.byContradiction
        intro hno
        apply hn
        refine ⟨rest, rfl, ?_⟩
        intro m hm
        apply Classical.byContradiction
        intro hne
        exact hno ⟨m, hm, hne⟩
      rcases net_not_single rest hr with e | e <;> rw [e] <;> rfl
    | single =>
      -- The `Fn` module comes after this one.
      have hr : ∃ m ∈ rest, m ≠ .single := by
        rcases List.mem_cons.mp hf with e | e
        · cases e
        · exact ⟨.fn, e, by decide⟩
      rcases net_not_single rest hr with e | e <;> rw [e] <;> rfl

/-- **The table is total.** Every pipeline falls under one of the four rows. -/
theorem rows_cover (mods : List Module) :
    (∀ m ∈ mods, m = .single) ∨ .all ∈ mods ∨ FirstFn mods ∨
      (.fn ∈ mods ∧ ¬ FirstFn mods) := by
  -- Either every module is `Single`, or some module is not.
  by_cases hs : ∀ m ∈ mods, m = .single
  · exact Or.inl hs
  · -- A module that is not `Single` is `All` or `Fn`.
    obtain ⟨m, hm, hne⟩ : ∃ m ∈ mods, m ≠ .single := by
      apply Classical.byContradiction
      intro hno
      apply hs
      intro m hm
      apply Classical.byContradiction
      intro hne
      exact hno ⟨m, hm, hne⟩
    cases m with
    | single => exact (hne rfl).elim
    | all => exact Or.inr (Or.inl hm)
    | fn =>
      by_cases hf : FirstFn mods
      · exact Or.inr (Or.inr (Or.inl hf))
      · exact Or.inr (Or.inr (Or.inr ⟨hm, hf⟩))

/-! ## The query: derived from its shape -/

/-- The parts of a query's shape its scope depends on. -/
structure Shape where
  -- It selects related documents.
  relations : Bool
  -- How many records aggregates over related documents hang off.
  hosts : Nat
  -- It has a `groupBy`.
  groupBy : Bool
  -- A top-level aggregate over a whole collection, or `order`, `limit` or `offset`.
  whole : Bool

/-- The query's scope. -/
inductive Query where
  -- One output per source document.
  | single
  -- Keyed by the root's docID.
  | root
  -- Keyed by the aggregate host's docID.
  | host
  -- Keyed by the tuple of host docIDs.
  | hostTuple
  -- Keyed by the group-key values.
  | groupBy
  -- Potentially every document.
  | all
  deriving DecidableEq, Repr

/-- Derive the query's scope from its shape. The rows are tried in this order:
    whole-collection first, then `groupBy`, then hosts, then relations. -/
def derive (s : Shape) : Query :=
  -- Anything that can read every document is `All`.
  if s.whole then .all
  -- Every document sharing the group-key values.
  else if s.groupBy then .groupBy
  -- Aggregates under more than one host.
  else if 2 ≤ s.hosts then .hostTuple
  -- Aggregates under one host.
  else if s.hosts = 1 then .host
  -- Relations without aggregates.
  else if s.relations then .root
  -- One collection, no relations.
  else .single

/-- One collection, no relations: `Single`. -/
theorem derive_single : derive ⟨false, 0, false, false⟩ = .single := by decide
/-- Relations without aggregates: keyed by the root. -/
theorem derive_root : derive ⟨true, 0, false, false⟩ = .root := by decide
/-- Aggregates under one host: keyed by the host. -/
theorem derive_host (r : Bool) : derive ⟨r, 1, false, false⟩ = .host := by cases r <;> decide
/-- Aggregates under two or more hosts: keyed by the tuple. -/
theorem derive_hostTuple (r : Bool) (n : Nat) (h : 2 ≤ n) :
    derive ⟨r, n, false, false⟩ = .hostTuple := by
  -- The `groupBy` and whole-collection rows do not apply; the hosts row does.
  simp [derive, h]
/-- `groupBy`: keyed by the group-key values. -/
theorem derive_groupBy (r : Bool) (n : Nat) : derive ⟨r, n, true, false⟩ = .groupBy := by
  -- The whole-collection row does not apply; the `groupBy` row does.
  simp [derive]
/-- Whole-collection aggregates, `order`, `limit` or `offset`: `All`. -/
theorem derive_all (r g : Bool) (n : Nat) : derive ⟨r, n, g, true⟩ = .all := by
  -- The first row applies.
  simp [derive]

/-! ## The shape: read from the query's syntax alone

A view-only peer holds the view's query and none of its source definitions, so
the shape is read from how the query is written. Two things written alike must
be taken alike, whatever they really read. -/

/-- What one part of a query really reads. -/
inductive Part where
  -- A plain field of the root document, selected or filtered on.
  | ownField
  -- The root's own foreign key, `_authorID` on a book that stores its author.
  | foreignKey
  -- A relation's ID read from the side that does not store it, `_publisherID`
  -- on a book whose publisher stores the link: it is read from the publisher.
  | secondaryId
  -- A filter on a path inside a JSON field of the root.
  | jsonPath
  -- A relation selected, or filtered through.
  | relation
  -- An aggregate over an inline array of the root.
  | arrayAggregate
  -- An aggregate over related documents.
  | relationAggregate
  deriving DecidableEq, Repr

/-- Whether a part reads a document other than the root. -/
def readsOther : Part → Bool
  -- These read only what the root document holds.
  | .ownField | .foreignKey | .jsonPath | .arrayAggregate => false
  -- These read a related document.
  | .secondaryId | .relation | .relationAggregate => true

/-- How a part is written: all the stored query shows of it. -/
inductive Form where
  -- A name with no selection under it, compared by operators only.
  | plain
  -- A name of the form `_<name>ID`, `_docID` excepted.
  | idField
  -- A selection under a name, or a filter that steps below one.
  | nested
  -- An aggregate and its target's name.
  | aggregate
  deriving DecidableEq, Repr

/-- How each part is written. -/
def formOf : Part → Form
  -- A plain name.
  | .ownField => .plain
  -- The two sides of a relation write its ID alike.
  | .foreignKey | .secondaryId => .idField
  -- A JSON path and a relation's field are written alike.
  | .jsonPath | .relation => .nested
  -- An inline array and a relation are aggregated alike.
  | .arrayAggregate | .relationAggregate => .aggregate

/-- The shape read from the parts of a query's root selection, as written. No
    `groupBy`, no `order`, `limit` or `offset`: those only move a query further
    from `Single`. -/
def shapeOf (forms : List Form) : Shape where
  -- An ID field or anything nested is taken as reading a related document.
  relations := forms.any fun f => f == .idField || f == .nested
  -- Aggregates on one selection hang off one host.
  hosts := if forms.any (· == .aggregate) then 1 else 0
  -- No `groupBy` is modelled here.
  groupBy := false
  -- Nor anything over the whole collection.
  whole := false

/-- A query that reads another document anywhere is never `Single`. -/
theorem reads_other_not_single (parts : List Part) (p : Part) (hp : p ∈ parts)
    (h : readsOther p = true) : derive (shapeOf (parts.map formOf)) ≠ .single := by
  -- The part is written in one of the forms taken as reading another document.
  have hf : formOf p = .aggregate ∨ formOf p = .idField ∨ formOf p = .nested := by
    cases p <;> simp_all [readsOther, formOf]
  -- That form is among the query's forms.
  have hm : formOf p ∈ parts.map formOf := List.mem_map.2 ⟨p, hp, rfl⟩
  -- Aggregates decide first.
  by_cases ha : (parts.map formOf).any (· == .aggregate) = true
  -- There is one: the query is keyed by its host.
  · simp [derive, shapeOf, ha]
  -- There is none, so the part is an ID field or nested, and the root row applies.
  · have hr : (parts.map formOf).any (fun f => f == .idField || f == .nested) = true := by
      -- Point at the part itself.
      refine List.any_eq_true.2 ⟨formOf p, hm, ?_⟩
      -- It is not an aggregate, as there is none.
      rcases hf with h1 | h1 | h1
      -- An aggregate: there would be one after all.
      · exact absurd (List.any_eq_true.2 ⟨formOf p, hm, by simp [h1]⟩) ha
      -- An ID field.
      · simp [h1]
      -- Something nested.
      · simp [h1]
    -- With relations and no aggregate the scope is `root`.
    have ha' : (parts.map formOf).any (· == .aggregate) = false := by simpa using ha
    simp [derive, shapeOf, hr, ha']

/-- A query of plain fields only is `Single`: the rule does not refuse everything. -/
theorem own_fields_single (parts : List Part) (h : ∀ p ∈ parts, p = .ownField) :
    derive (shapeOf (parts.map formOf)) = .single := by
  -- No part is written as an aggregate.
  have ha : (parts.map formOf).any (· == .aggregate) = false := by
    refine List.any_eq_false.2 fun f hf => ?_
    obtain ⟨p, hp, rfl⟩ := List.mem_map.1 hf
    simp [h p hp, formOf]
  -- No part is written as an ID field or nested.
  have hr : (parts.map formOf).any (fun f => f == .idField || f == .nested) = false := by
    refine List.any_eq_false.2 fun f hf => ?_
    obtain ⟨p, hp, rfl⟩ := List.mem_map.1 hf
    simp [h p hp, formOf]
  -- So only the last row applies.
  simp [derive, shapeOf, hr, ha]

/-- The price: a query of the root's own foreign key reads one document and is
    still not `Single`. -/
theorem foreign_key_not_single :
    readsOther .foreignKey = false ∧ derive (shapeOf [formOf .foreignKey]) = .root := by decide

/-- No reading of the syntax avoids that price: whatever is decided from how a
    part is written is decided alike for a foreign key and for an ID another
    document holds, though only the second reads another document. -/
theorem no_reading_tells_them_apart (read : Form → Bool) :
    read (formOf .foreignKey) = read (formOf .secondaryId) ∧
      readsOther .foreignKey ≠ readsOther .secondaryId :=
  -- They are written alike, and read differently.
  ⟨rfl, by decide⟩

/-- RED witness, the bug this rule replaces: only what is nested is taken as a
    relation, so a relation's ID is taken as the root's own field. -/
def redShapeOf (forms : List Form) : Shape where
  -- The ID field is forgotten.
  relations := forms.any (· == .nested)
  hosts := if forms.any (· == .aggregate) then 1 else 0
  -- No `groupBy` is modelled here.
  groupBy := false
  -- Nor anything over the whole collection.
  whole := false

/-- Under the broken rule a query that reads its publisher's document is
    `Single`: a change to the publisher would leave its output stale. -/
theorem red_id_taken_as_own_is_single :
    readsOther .secondaryId = true ∧ derive (redShapeOf [formOf .secondaryId]) = .single := by
  decide

/-! ## Combined: one kind of input group -/

/-- The kind of a view's input groups. -/
inductive Kind where
  -- A group of one: query `Single`, lens `Single`.
  | source
  -- Relations without aggregates.
  | root
  -- Aggregates under one host.
  | host
  -- Aggregates under several hosts.
  | hostTuple
  -- `groupBy`.
  | groupBy
  -- A lens `Fn`.
  | lensFn
  -- All scope, from either stage.
  | all
  deriving DecidableEq, Repr

/-- Combine the query's scope and the lens's net scope into the group kind. -/
def combine : Query → Module → Kind
  -- Either stage `All`: one group, the whole view.
  | .all, _ => .all
  | _, .all => .all
  -- A lens `Fn` groups by its grouping ID.
  | _, .fn => .lensFn
  -- A lens `Single` keeps the query's key.
  | .single, .single => .source
  | .root, .single => .root
  | .host, .single => .host
  | .hostTuple, .single => .hostTuple
  | .groupBy, .single => .groupBy

/-- **`All` from either stage.** The view is one group, refreshed in
    full, exactly when the query or the lens is `All`. -/
theorem combine_all_iff (q : Query) (l : Module) :
    combine q l = .all ↔ (q = .all ∨ l = .all) := by
  -- Check all 18 cases.
  cases q <;> cases l <;> decide

/-- **The 2-by-2 table.** With neither stage `All`: lens `Fn` gives one group
    per lens grouping ID; lens `Single` gives one group per document for a
    `Single` query and one per query key for a grouped query. -/
theorem combine_table :
    combine .single .single = .source ∧
    combine .single .fn = .lensFn ∧
    combine .root .single = .root ∧ combine .host .single = .host ∧
    combine .hostTuple .single = .hostTuple ∧ combine .groupBy .single = .groupBy ∧
    combine .root .fn = .lensFn ∧ combine .host .fn = .lensFn ∧
    combine .hostTuple .fn = .lensFn ∧ combine .groupBy .fn = .lensFn := by
  -- Each entry is computed.
  decide

/-- The view's group kind, from its query shape and lens modules. Both are
    part of the view definition, so only a new definition changes it. -/
def viewKind (s : Shape) (mods : List Module) : Kind := combine (derive s) (netScope mods)

/-! ## Members: the union of the inputs of a group's outputs -/

section Members

variable {O D G : Type}

/-- Document `d` is a member of group `g`: some output in the group depends on it.
    `deps o` is what output `o` depends on; `key o` is the group it is in. -/
abbrev Member (deps : O → D → Prop) (key : O → G) (g : G) (d : D) : Prop :=
  ∃ o, key o = g ∧ deps o d

/-- **A group pins every input of its outputs.** -/
theorem members_pin (deps : O → D → Prop) (key : O → G) (o : O) (d : D)
    (h : deps o d) : Member deps key (key o) d :=
  -- The output itself is the witness.
  ⟨o, rfl, h⟩

/-- **Coarser groups are unions of finer ones.** If the coarse grouping is a
    function of the fine one, a coarse group's members are the members of the
    fine groups it merges. -/
theorem coarsen_union {H : Type} (deps : O → D → Prop) (fine : O → G) (f : G → H)
    (h : H) (d : D) :
    Member deps (fun o => f (fine o)) h d ↔ ∃ g, f g = h ∧ Member deps fine g d := by
  constructor
  · -- An output of the coarse group sits in one fine group that `f` maps there.
    intro ⟨o, ho, hd⟩
    exact ⟨fine o, ho, o, rfl, hd⟩
  · -- An output of a merged fine group is an output of the coarse group.
    intro ⟨g, hg, o, ho, hd⟩
    exact ⟨o, by show f (fine o) = h; rw [ho, hg], hd⟩

/-- **The `All` group holds every input.** With one key for every output, the
    group's members are every input of every output. -/
theorem all_holds_every_input (deps : O → D → Prop) (c : G) (d : D) :
    Member deps (fun _ => c) c d ↔ ∃ o, deps o d := by
  constructor
  · intro ⟨o, _, hd⟩; exact ⟨o, hd⟩
  · intro ⟨o, hd⟩; exact ⟨o, rfl, hd⟩

/-- A grouping is sound for a module when outputs the module's state links
    always land in one group. -/
abbrev Sound (key : O → G) (spans : O → O → Prop) : Prop := ∀ a b, spans a b → key a = key b

/-- **Sound for each module, sound for both.** -/
theorem sound_union (key : O → G) (s₁ s₂ : O → O → Prop)
    (h₁ : Sound key s₁) (h₂ : Sound key s₂) :
    Sound key (fun a b => s₁ a b ∨ s₂ a b) := by
  -- Each link is one module's, and that module's soundness keeps it together.
  intro a b h
  rcases h with h | h
  · exact h₁ a b h
  · exact h₂ a b h

/-- Outputs linked by a chain of steps of `r`. -/
inductive Chain (r : O → O → Prop) : O → O → Prop where
  -- One step.
  | step {a b} : r a b → Chain r a b
  -- A step, then a chain.
  | cons {a b c} : r a b → Chain r b c → Chain r a c

/-- **Closed under sharing a group at any stage.** A sound grouping keeps a
    whole chain of linked outputs together. -/
theorem sound_chain (key : O → G) (r : O → O → Prop) (h : Sound key r) :
    Sound key (Chain r) := by
  -- Follow the chain, one step at a time.
  intro a b c
  induction c with
  | step s => exact h _ _ s
  | cons s _ ih => exact (h _ _ s).trans ih

end Members

/-- Two authors: both in the EU, with different publishers. -/
def region : Bool → Nat := fun _ => 0
-- Their publishers differ.
def publisher : Bool → Nat := fun b => if b then 1 else 2

/-- **Concatenating grouping IDs splits a group.** Module 1 ranks authors
    within a region, so its state links two EU authors; grouping by
    (region, publisher) puts them in different groups. -/
theorem concat_splits :
    ¬ Sound (fun b => (region b, publisher b)) (fun a b => region a = region b) := by
  -- The two authors share a region, but their concatenated IDs differ.
  intro h
  have := h true false rfl
  simp [region, publisher] at this

end ViewInputScope
