/-!
A reader selects a list of fields, possibly with a star. One star covers
all matching table occurrences in order, even tables with no matches. Each
occurrence supplies its declared fields, not just the join key. A missing
row leaves every one of its places empty. It must never move another row's
values or change what the header promised.

Rust: crates/database/pg-compat/src/handler/query_join/bind.rs expand_wildcards and BoundJoin::bind;
crates/database/pg-compat/src/handler/query_join.rs JoinWalker::window
and encode_join_rows. We start after
qualifier resolution, with the ordered occurrences matched by a star. We do
not model SQL syntax, the schema provider, or the wire representation.
-/
namespace PgJoinWidth

-- A slot names a table occurrence and a field; names may repeat.
abbrev Slot := Nat × String
-- A source lists that occurrence's declared scalar fields in schema order.
abbrev Source := Nat × List String
-- A lookup returns none when either the document or its field is absent.
abbrev Lookup := Slot → Option String

-- Give each declared field the number of its own occurrence.
def allocate (source : Source) : List Slot :=
  source.2.map (fun field => (source.1, field)) -- Never inspect a sample row.

-- A star visits each matching source once, in order.
def wildcard (sources : List Source) := sources.flatMap allocate

-- A star contributes exactly this occurrence's fields between its neighbors.
theorem own_slots (before after : List Source) (table : Nat) (fields : List String) :
    wildcard (before ++ (table, fields) :: after) = -- Find this occurrence inside the star.
      wildcard before ++ fields.map (fun field => (table, field)) ++ wildcard after := by
  simp [wildcard, allocate, List.append_assoc] -- Split the expansion at its boundaries.

-- Each declared field adds one slot, including fields that nobody matched.
theorem wildcard_width (sources : List Source) :
    (wildcard sources).length = (sources.map (fun source => source.2.length)).sum := by
  induction sources with -- Count tables from left to right.
  | nil => rfl -- No tables means no slots.
  | cons source rest ih =>
    simp only [wildcard, List.flatMap_cons, List.length_append, List.map_cons, List.sum_cons] at ih ⊢
    rw [ih] -- The remaining tables were counted by the induction hypothesis.
    simp [allocate] -- This occurrence adds one slot per declared field.

-- Fill the header by occurrence, retaining an empty cell on a miss.
def row (slots : List Slot) (lookup : Lookup) := slots.map lookup

-- The wire row has exactly the width promised by the header.
theorem same_width (slots : List Slot) (lookup : Lookup) :
    (row slots lookup).length = slots.length := by
  simp [row] -- Each slot, even an empty one, contributes exactly one value.

-- Earlier misses cannot change the value at a later position.
theorem later_slot (before after : List Slot) (slot : Slot) (lookup : Lookup) :
    (row (before ++ slot :: after) lookup)[before.length]? = some (lookup slot) := by
  simp [row] -- Skip the preceding slots without inspecting their values.

-- If the table missed, all the slots allocated to it are empty.
theorem missing_table (fields : List String) (table : Nat) (lookup : Lookup)
    (miss : ∀ name, lookup (table, name) = none) : -- No field of this table has a value.
    row (allocate (table, fields)) lookup = List.replicate fields.length none := by
  induction fields with -- Visit each declared field in turn.
  | nil => rfl -- There are no slots to fill.
  | cons name rest ih => -- Leave one empty cell and continue.
    simp only [allocate, row, List.map_cons, List.length_cons, List.replicate_succ, miss]
    exact congrArg (List.cons none) ih -- The remaining cells are empty too.

end PgJoinWidth
