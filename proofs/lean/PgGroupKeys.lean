/-
A client reads a column label before reading any group keys. A label must
survive even an empty result. Every present key must go through the codec
for that label, and a null must stay absent. We assume ordinary scalar
encoding round-trips; this proof checks the grouped wrapper, not formatting.
Rust: crates/database/pg-compat/src/handler/query_aggregate.rs,
handle_group_by and encode_grouped_response; src/encode.rs, encode_value.
-/
namespace PgGroupKeys

-- A column has a schema type, a scalar writer and the matching client reader.
structure Column (Value : Type) where
  oid : Nat -- PostgreSQL's numeric type label.
  write : Value → String -- Ordinary text-format scalar encoding.
  read : String → Option Value -- Bad text fails rather than becoming a value.
  correct : ∀ v, read (write v) = some v -- Ordinary values survive the trip.

-- Pick any scalar domain, including fractional values.
variable {Value : Type} (col : Column Value)

-- Emit the type even when there are no keys; write only present values.
def send (keys : List (Option Value)) : Nat × List (Option String) :=
  (col.oid, keys.map (Option.map col.write)) -- Null needs no text payload.

-- The schema alone decides the label, regardless of the rows.
theorem schema_label (keys : List (Option Value)) : (send col keys).1 = col.oid := by
  rfl -- The first component never consults the list.

-- A client recovers every key in order, including nulls and the empty list.
theorem keys_round_trip (keys : List (Option Value)) :
    (send col keys).2.map (fun text => text.bind col.read) = keys := by
  induction keys with -- Read one row and then the remaining rows.
  | nil => rfl -- No rows produce no values.
  | cons key rest ih => -- The tail already round-trips.
    cases key with -- Only a present key uses the scalar codec.
    | none => exact congrArg (List.cons none) ih -- Both sides start with null.
    | some v => -- The ordinary codec recovers the head, and induction the tail.
      exact congr (congrArg List.cons (col.correct v)) ih

-- Binding uses the snapshot's source, while the header uses the SQL label.
-- The two names may even denote different columns in the same collection.
def project (snapshot : String → Column Value) (rows : List (String → Option Value))
    (source label : String) : String × Nat × List (Option String) :=
  (label, send (snapshot source) (rows.map (fun row => row source)))

theorem alias_preserves_source (snapshot : String → Column Value)
    (rows : List (String → Option Value)) (source label : String) :
    let wire := project snapshot rows source label
    wire.1 = label ∧ wire.2.1 = (snapshot source).oid ∧
    wire.2.2.map (fun text => text.bind (snapshot source).read) =
      rows.map (fun row => row source) := by
  exact ⟨rfl, rfl, keys_round_trip (snapshot source) _⟩

end PgGroupKeys

#print axioms PgGroupKeys.schema_label
#print axioms PgGroupKeys.keys_round_trip
#print axioms PgGroupKeys.alias_preserves_source
