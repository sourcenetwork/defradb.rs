/-!
# SchemaListedTypes: one missing type does not cost a node its GraphQL schema

The story, in plain words. A node builds one GraphQL schema for every
collection it lists. A relation field names the collection it points to by ID,
and the schema turns that ID into the name of a type. If the node lists no
collection with that ID, the field points at a type the schema does not have,
and the GraphQL library refuses the whole schema. Introspection then fails for
every collection of the node, and so does every request with variables.

Who acts: a node that receives a view. The view's `books: [BookView]` names
`BookView` by ID. The node may never receive that type, because no peer served
it, or may hold it unlisted, because another collection already has its name.

What must never happen:
* a field of the schema names a type the schema lacks (`every_target_is_listed`);
* a field whose type is listed is left out (`a_listed_target_keeps_its_field`);
* a node that lists every type it names gets another schema than before
  (`nothing_missing_changes_nothing`).

`old_schema_has_a_dangling_field` shows the schema before this rule really
named a type it did not have.

Rust anchors: `listed_fields` and `build_introspection_schema` in
`crates/engine/query/src/runner/introspection/mod.rs`. A mutation input names
no other type (`RelationTargetIdentity.lean`,
`mutation_input_is_always_an_input_type`), so it keeps every field.
-/

namespace SchemaListedTypes

/-- What a field holds. -/
inductive Kind where
  -- A value of its own: it names no other collection.
  | scalar
  -- A relation, by what its field names the collection it points to by: its
  -- ID, or its name where the field kept only that.
  | relation (target : Nat)
  deriving DecidableEq, Repr

/-- A collection the node lists. -/
structure Coll where
  -- Its collection ID.
  id : Nat
  -- Its fields: each a name and what it holds.
  fields : List (String × Kind)

/-- Whether the node lists a collection with this ID. -/
def lists (colls : List Coll) (target : Nat) : Bool :=
  -- Look through every listed collection.
  colls.any fun c => c.id == target

/-- Whether the schema can name what the field holds. -/
def named (colls : List Coll) : Kind → Bool
  -- A scalar's type is always in the schema.
  | .scalar => true
  -- A relation's type is there only when its collection is listed.
  | .relation target => lists colls target

/-- The fields a collection's type has in the schema (`listed_fields`). -/
def listedFields (colls : List Coll) (c : Coll) : List (String × Kind) :=
  -- Keep the fields whose type the schema has.
  c.fields.filter fun field => named colls field.2

/-- **Every field in the schema names a type the schema has.** -/
theorem every_target_is_listed (colls : List Coll) (c : Coll) (name : String) (target : Nat)
    (kept : (name, Kind.relation target) ∈ listedFields colls c) :
    ∃ d ∈ colls, d.id = target := by
  -- A kept field passed the filter, so its target is listed.
  simpa [listedFields, named, lists] using (List.mem_filter.mp kept).2

/-- **A relation to a listed collection keeps its field.** -/
theorem a_listed_target_keeps_its_field (colls : List Coll) (c d : Coll) (name : String)
    (held : d ∈ colls) (field : (name, Kind.relation d.id) ∈ c.fields) :
    (name, Kind.relation d.id) ∈ listedFields colls c := by
  -- The field is one of the collection's, and its target is found.
  refine List.mem_filter.mpr ⟨field, ?_⟩
  -- The collection itself is the one the search finds.
  simpa [named, lists] using ⟨d, held, rfl⟩

/-- **A scalar field is never left out.** -/
theorem a_scalar_keeps_its_field (colls : List Coll) (c : Coll) (name : String)
    (field : (name, Kind.scalar) ∈ c.fields) :
    (name, Kind.scalar) ∈ listedFields colls c :=
  -- A scalar always passes the filter.
  List.mem_filter.mpr ⟨field, rfl⟩

/-- **When every type is listed, the schema is the one it was before.** -/
theorem nothing_missing_changes_nothing (colls : List Coll) (c : Coll)
    (all : ∀ field ∈ c.fields, named colls field.2 = true) :
    listedFields colls c = c.fields :=
  -- A filter that every field passes keeps the list as it is.
  List.filter_eq_self.mpr all

/-- `UserView { name books: [BookView] }`, where `BookView` has ID 7. -/
def userView : Coll := { id := 1, fields := [("name", .scalar), ("books", .relation 7)] }

/-- **RED: the schema before this rule named a type it did not have.** It took
every field, and a node that lists `UserView` alone has no type for `books`. -/
theorem old_schema_has_a_dangling_field :
    ∃ field ∈ userView.fields, named [userView] field.2 = false :=
  -- The field is `books`: no listed collection has ID 7.
  ⟨("books", .relation 7), by decide, by decide⟩

/-- **The same node now lists the view with its `name` alone.** -/
theorem the_view_keeps_its_name : listedFields [userView] userView = [("name", .scalar)] := by
  -- Compute it.
  decide

end SchemaListedTypes
