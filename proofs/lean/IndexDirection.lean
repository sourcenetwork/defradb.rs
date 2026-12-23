/-!
A client asks to create an index. Autocommit must check its permissions before
answering a kind error. A vector field cannot descend, but an ordered field can.
The CLI first checks how many colon-separated parts a field has.
Rust: crates/database/db/src/index/manager/mod.rs IndexManager::requested_kind;
crates/database/db/src/index/client.rs DB::create_index_as;
crates/surfaces/http/src/handlers/index/go_api.rs go_create_index;
crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::indexed_fields.
-/
namespace IndexDirection

-- These are distinct observable outcomes, not interchangeable errors.
inductive Reply where
  | getDenied | createDenied | kind | direction | accepted
  deriving DecidableEq

-- Existing kind errors are represented by one flag; permission always comes first.
def decideRequest (getAllowed createAllowed vector descending invalid : Bool) : Reply :=
  if !getAllowed then .getDenied -- Collection access is the first decision.
  else if !createAllowed then .createDenied -- Creation permission is next.
  else if invalid then .kind -- Preserve existing kind-validation order.
  else if vector && descending then .direction -- Only vector direction is forbidden.
  else .accepted -- A valid request can stage its index.

-- A caller without collection access never learns a kind error instead.
theorem get_first (c v d i : Bool) : decideRequest false c v d i = .getDenied := by
  rfl -- The first branch wins regardless of the request.

-- A caller who can read but cannot create gets the creation refusal.
theorem create_first (v d i : Bool) : decideRequest true false v d i = .createDenied := by
  rfl -- The second permission branch precedes validation.

-- A well-shaped descending vector request is refused.
theorem descending_vector : decideRequest true true true true false = .direction := by
  decide -- Evaluate the direction branch.

-- Ascending vectors and descending ordered fields remain accepted.
theorem positives : decideRequest true true true false false = .accepted ∧
    decideRequest true true false true false = .accepted := by
  decide -- Only the conjunction of vector and descending is forbidden.

-- Publication is permitted only for an accepted request.
def stages (reply : Reply) : Bool := reply == .accepted

-- Direction refusal cannot leave a staged index.
theorem no_residue : stages (decideRequest true true true true false) = false := by
  decide -- The refused result cannot select the publication branch.

-- The parser distinguishes malformed shape from an unknown order.
inductive Parsed where
  | malformed | badOrder | valid
  deriving DecidableEq

-- A third segment must be refused before the second segment is interpreted.
def parse (segments : Nat) (validOrder : Bool) : Parsed :=
  if segments > 2 then .malformed -- Extra colons take precedence.
  else if segments = 2 && !validOrder then .badOrder -- Only one order may be read.
  else .valid -- An omitted order defaults to ascending.

-- Every extra-colon field is malformed, even when its order is also invalid.
theorem shape_first (n : Nat) (order : Bool) (extra : n > 2) :
    parse n order = .malformed := by
  simp [parse, extra] -- The shape branch ignores the order entirely.

end IndexDirection
