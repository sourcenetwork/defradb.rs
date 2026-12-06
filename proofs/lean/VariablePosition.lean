/-!
A variable declaration must fit the input position before its value is used.
Lists do not accept scalar declarations, and nullable declarations do not fill
non-null positions. This models `compatible` and the default handling in
`Walk::value` in both
`crates/engine/query/src/query_parse/variable_positions.rs` and
`crates/engine/query/src/query_parse/variable_positions_disabled.rs`.
-/
namespace VariablePosition
-- A named scalar, a list, or a required value.
inductive Ty where
  -- A named GraphQL type.
  | named : String → Ty
  -- A list of values of the given type.
  | list : Ty → Ty
  -- A value that cannot be null.
  | required : Ty → Ty
  deriving DecidableEq
-- Subtyping checks wrappers before comparing names.
def compatible : Ty → Ty → Bool
  -- Two required wrappers are compared by their contents.
  | .required actual, .required expected => compatible actual expected
  -- A required value can be used where null is allowed.
  | .required actual, expected => compatible actual expected
  -- A nullable value cannot fill a required position.
  | _, .required _ => false
  -- Lists compare their element types, including nullability.
  | .list actual, .list expected => compatible actual expected
  -- Scalar names must match exactly.
  | .named actual, .named expected => actual == expected
  -- Scalar/list mismatches are never coerced at variable positions.
  | _, _ => false
-- Every declaration fits a position of exactly its own type.
theorem reflexive (ty : Ty) : compatible ty ty = true := by
  induction ty with
  | named name => simp [compatible]
  | list inner proof => simpa [compatible] using proof
  | required inner proof => simpa [compatible] using proof
-- A scalar declaration never fits a list position.
theorem scalar_not_list (name : String) (inner : Ty) :
    compatible (.named name) (.list inner) = false := by
  rfl
-- List element nullability is checked rather than ignored.
theorem nullable_element_not_required (name : String) :
    compatible (.list (.named name)) (.list (.required (.named name))) = false := by
  rfl
-- Go treats a declaration with any default, even null, as required at its uses.
def effective (ty : Ty) (hasDefault : Bool) : Ty :=
  -- An already required declaration keeps its one required wrapper.
  match ty with
  | .required _ => ty
  -- Only the existence of a default matters, not its value.
  | _ => if hasDefault then .required ty else ty
-- A default lets a nullable named declaration fill its required position.
theorem default_fills_required (name : String) :
    compatible (effective (.named name) true) (.required (.named name)) = true := by
  simp [effective, compatible]
-- Without a default, the same nullable declaration cannot fill that position.
theorem no_default_stays_nullable (name : String) :
    compatible (effective (.named name) false) (.required (.named name)) = false := by
  rfl
end VariablePosition
