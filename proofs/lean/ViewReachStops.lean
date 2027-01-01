/-!
# ViewReachStops: a view's rows already hold what the view embeds

The story, in plain words. Before a node builds a stored view it asks: do I
hold every collection this view reads? If yes it maintains the view, and
builds it from what it holds. If not it is a view-only peer for it, and waits
for another node's output.

The node answers by walking the view's query. The query starts at a
collection. Each relation it follows leads to another one, and one the node
does not hold makes the answer "no".

A query can also start at another view, `UserView { name books { title } }`.
There `books` is a list of `BookView`, a type `UserView` embeds. `BookView` has
no documents: the books are inside `UserView`'s own rows. So reading them reads
nothing but `UserView`. A node that received `UserView` from a peer never counts
`BookView` as held, because a received type is not active. The walk used to
answer "no" there, and the outer view waited for output that no peer can send,
since a view over another view does not sync.

What must never happen:
* a view over a view the node holds waits for a peer
  (`a_view_over_a_held_view_is_maintained`);
* a view that reads a real collection the node lacks is built without it
  (`a_missing_source_is_still_missing`);
* the answer changes for a view that reads no other view
  (`without_views_nothing_changes`).

`old_walk_waits_for_an_embedded_type` shows the old walk got the first one
wrong.

Rust anchors: `Reach::related` and `Reach::of` in
`crates/database/views/src/reach.rs`, through `view_role` in
`crates/database/views/src/role.rs`. The query is modelled as the paths of
field names it reads, one at a time: the code walks a tree of selections,
filters and aggregates, and answers "no" when any one path does.
-/

namespace ViewReachStops

/-- A collection the node holds. -/
structure Coll where
  -- Its collection ID.
  id : Nat
  -- Whether it is a view, or a type a view embeds: its rows are a view's output.
  isOutput : Bool
  -- Its relation fields: each a name and the ID it points to.
  relations : List (String × Nat)

/-- The collection a relation field of `c` points to, if `name` is one. -/
def target (c : Coll) (name : String) : Option Nat :=
  -- Look the field up by its name.
  c.relations.lookup name

/-- The held collection with this ID. -/
def find (held : List Coll) (id : Nat) : Option Coll :=
  -- The first one that has it.
  held.find? fun d => d.id == id

/-- Whether reading `path` from `c` needs a collection the node lacks. -/
def missing (held : List Coll) : Coll → List String → Bool
  -- Nothing left to read.
  | _, [] => false
  -- Read one more field.
  | c, name :: rest => match target c name with
    -- A field of the row itself: go on inside it.
    | none => missing held c rest
    -- A relation: look for the collection it points to.
    | some id => match find held id with
      -- Held: go on there.
      | some d => missing held d rest
      -- Not held: a gap, unless the row already holds it, as a view's does.
      | none => !c.isOutput

/-- The walk before this rule: every collection not held was a gap. -/
def oldMissing (held : List Coll) : Coll → List String → Bool
  -- Nothing left to read.
  | _, [] => false
  -- Read one more field.
  | c, name :: rest => match target c name with
    -- A field of the row itself: go on inside it.
    | none => oldMissing held c rest
    -- A relation: look for the collection it points to.
    | some id => match find held id with
      -- Held: go on there.
      | some d => oldMissing held d rest
      -- Not held: always a gap.
      | none => true

/-- **A view over a view the node holds needs nothing else.** A view's
relations point only to types it embeds, which `embeds` says of the held ones. -/
theorem a_view_over_a_held_view_is_maintained (held : List Coll)
    (embeds : ∀ c : Coll, c.isOutput = true → ∀ name id d,
      target c name = some id → find held id = some d → d.isOutput = true)
    (path : List String) :
    ∀ c : Coll, c.isOutput = true → missing held c path = false := by
  -- Read the path one field at a time.
  induction path with
  -- Nothing to read.
  | nil => intro c _; rfl
  -- One field, then the rest.
  | cons name rest rest_ok =>
    intro c output
    -- Open the walk at this field.
    unfold missing
    -- What the field is.
    split
    -- A field of the row: the rest is read from the same view.
    · exact rest_ok c output
    -- A relation to `id`.
    · rename_i id points
      -- Whether the node holds that type.
      split
      -- Held: it is embedded by a view, so the same argument holds for it.
      · rename_i d found
        exact rest_ok d (embeds c output name id d points found)
      -- Not held: the row already has it.
      · simp [output]

/-- **A real collection the node lacks still makes it a view-only peer.** -/
theorem a_missing_source_is_still_missing (held : List Coll) (c : Coll) (name : String)
    (id : Nat) (rest : List String) (source : c.isOutput = false)
    (points : target c name = some id) (lacks : find held id = none) :
    missing held c (name :: rest) = true := by
  -- The walk reaches the relation, finds nothing, and `c` is no view.
  simp [missing, points, lacks, source]

/-- **Where no view is read, the answer is the one it always was.** -/
theorem without_views_nothing_changes (held : List Coll)
    (sources : ∀ d ∈ held, d.isOutput = false) (path : List String) :
    ∀ c : Coll, c.isOutput = false → missing held c path = oldMissing held c path := by
  -- Read the path one field at a time.
  induction path with
  -- Nothing to read.
  | nil => intro c _; rfl
  -- One field, then the rest.
  | cons name rest rest_same =>
    intro c source
    -- Open both walks at this field.
    unfold missing oldMissing
    -- What the field is.
    split
    -- A field of the row: the rest agrees.
    · exact rest_same c source
    -- A relation.
    · split
      -- Held: it is a source too, and the rest agrees.
      · rename_i d found
        exact rest_same d (sources d (List.mem_of_find?_eq_some found))
      -- Not held: both walks report the gap.
      · simp [source]

/-- `UserView`, with ID 1, whose `books` is a list of the embedded type 7. -/
def userView : Coll := { id := 1, isOutput := true, relations := [("books", 7)] }

/-- **RED: the old walk waited for a type that is already in the rows.** The
node holds `UserView`, and `UserView { books { title } }` needs nothing more. -/
theorem old_walk_waits_for_an_embedded_type :
    oldMissing [userView] userView ["books", "title"] = true
      ∧ missing [userView] userView ["books", "title"] = false := by
  -- Compute both.
  decide

end ViewReachStops
