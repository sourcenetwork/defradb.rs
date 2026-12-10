/-!
An index response carries the same fields in its legacy top level and its
kind configuration. Ordered fields retain direction; vectors retain names.
The CLI forwards the wire response without projecting away ID or kind.
This models the HTTP go_description serializer, the CLI's index_fields
parser and IndexNewArgs::execute in crates/entry-points/cli.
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
