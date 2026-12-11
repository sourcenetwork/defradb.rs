/-!
An index response carries the same fields in its legacy top level and its
kind configuration. Ordered fields retain direction; vectors retain names.
The CLI forwards the wire response without projecting away ID or kind.
Full-text creation is outside this CLI path. Its separate HTTP response
shape is checked by the dynamic full-text create scenario.
Rust: `crates/surfaces/http/src/handlers/index/go_description.rs`
`GoIndexDescription::serialize`,
`crates/entry-points/cli/src/commands/client/index_fields.rs` `parse`, and
`crates/entry-points/cli/src/commands/client/index.rs` `IndexNewArgs::execute`.
The HTTP go_create_index handler and IndexAdapter preserve stored fields;
serialize_listed_description keeps the existing listing configuration shape.
-/
namespace IndexCreateOutput
-- An indexed field's name and sort direction.
structure Field where
  -- The identifier supplied by the caller.
  name : String
  -- True means descending key order.
  descending : Bool
  deriving DecidableEq
-- The kind config carries ordered fields or vector field names.
inductive KindFields where
  -- Ordered fields include direction.
  | ordered (fields : List Field)
  -- Vector field names have no direction.
  | vector (fields : List String)
  deriving DecidableEq
-- The fields recorded in each kind's configuration.
def kindFields (vector : Bool) (fields : List Field) : KindFields :=
  -- Vectors use field names; ordered indexes use the complete descriptions.
  if vector then .vector (fields.map Field.name) else .ordered fields
-- Ordered output retains the complete field list, including directions.
theorem ordered_fields (fields : List Field) :
    kindFields false fields = .ordered fields := by
  rfl
-- Vector output retains the field names in their original order.
theorem vector_fields (fields : List Field) :
    kindFields true fields = .vector (fields.map Field.name) := by
  rfl
-- The CLI returns the wire value rather than a normalized projection.
def printResponse {Wire : Type} (wire : Wire) : Wire := wire
-- Printing preserves every component, whatever the wire representation.
theorem print_unchanged {Wire : Type} (wire : Wire) : printResponse wire = wire := by
  rfl
-- The HTTP adapter forwards full field descriptions rather than just names.
def persistFields (fields : List Field) : List Field := fields
-- Forwarding to storage preserves every requested field and direction.
theorem persisted_fields (fields : List Field) : persistFields fields = fields := by
  -- No projection or rebuilding may change a direction.
  rfl
-- A listing retains top-level fields but has no create-only kind fields.
def listFields (stored : List Field) : List Field × Option KindFields := (stored, none)
-- Reading the listing returns the requested directions without changing its kind shape.
theorem listing_fields (fields : List Field) :
    listFields (persistFields fields) = (fields, none) := by
  -- Storage and listing each forward the complete field descriptions.
  rfl
-- The recognized direction spellings, after splitting at the colon.
inductive DirectionToken where
  -- A field without a suffix uses ascending order.
  | absent
  -- Either case of ASC is ascending.
  | asc
  -- Either case of DESC is descending.
  | desc
  -- Any other direction is invalid.
  | invalid
  deriving DecidableEq
-- Parsing does not turn an invalid direction into a default.
def parseDirection : DirectionToken → Option Bool
  -- Missing or ASC means ascending.
  | .absent | .asc => some false
  -- DESC sets the descending flag.
  | .desc => some true
  -- A malformed suffix cannot produce a request flag.
  | .invalid => none
-- A descending suffix must set the descending flag on the request.
theorem desc_preserved : parseDirection .desc = some true := by
  rfl
-- An invalid suffix is rejected before a request is sent.
theorem invalid_refused : parseDirection .invalid = none := by
  rfl
end IndexCreateOutput
