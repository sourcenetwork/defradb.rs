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
-- Both routes to Commit links need ID lists; version-count bounds need Int.
inductive NestedPosition where
  -- A heads/links argument under the root _commits field.
  | rootCommitLink
  -- The same argument under a collection's _version field.
  | versionCommitLink
  -- A limit or offset under COUNT(_version: ...).
  | versionCount
  -- Commit COUNT selects a field through its own enum.
  | commitCount
  -- Numeric commit aggregates use the numeric-field enum.
  | commitNumeric
  -- A directive below a signature still needs a required Boolean.
  | signatureDirective
  -- Journal pages expose entry objects whose directives keep the Boolean type.
  | journalDirective
  -- Grouping preserves the type of nested commit links.
  | groupedCommitLink

-- These are the native schema's expected types for the browser's nested routes.
def nestedExpected : NestedPosition → Ty
  -- Count selectors take an optional integer, not a string.
  | .versionCount => .named "Int"
  -- Aggregate selectors are enums, not arbitrary strings.
  | .commitCount => .named "commitCountFieldArg"
  -- All four numeric aggregates share this enum.
  | .commitNumeric => .named "commitNumericFieldArg"
  -- Descending into an object never weakens directive arguments.
  | .signatureDirective | .journalDirective => .required (.named "Boolean")
  -- Commit links take optional lists whose ID elements cannot be null.
  | .rootCommitLink | .versionCommitLink | .groupedCommitLink =>
      .list (.required (.named "ID"))

-- A string cannot replace a commit aggregate's field enum.
theorem commit_aggregate_refuses_string :
    compatible (.named "String") (nestedExpected .commitCount) = false ∧
    compatible (.named "String") (nestedExpected .commitNumeric) = false := by
  -- Both enum names differ from String.
  decide

-- A directive under a signature retains its required Boolean type.
theorem signature_directive_refuses_string :
    compatible (.named "String") (nestedExpected .signatureDirective) = false := by
  -- A nullable String cannot fill a required Boolean.
  rfl

-- A directive below a journal entry retains its required Boolean type.
theorem journal_directive_refuses_string :
    compatible (.named "String") (nestedExpected .journalDirective) = false := by
  -- Traversing the entry object does not weaken a directive's argument.
  rfl

-- Grouping does not let a scalar ID fill a nested list argument.
theorem grouped_commit_link_refuses_scalar :
    compatible (.named "ID") (nestedExpected .groupedCommitLink) = false := by
  -- The nested link retains its list wrapper.
  rfl

-- A scalar ID declaration cannot fill a root commit link's list argument.
theorem root_commit_link_refuses_scalar :
    compatible (.named "ID") (nestedExpected .rootCommitLink) = false := by
  -- List arguments cannot coerce a scalar variable declaration.
  rfl

-- A collection's _version route preserves the same ID-list requirement.
theorem version_commit_link_refuses_scalar :
    compatible (.named "ID") (nestedExpected .versionCommitLink) = false := by
  -- Walking through _version must not discard its nested argument's type.
  rfl

-- A version-count limit or offset cannot use a String variable declaration.
theorem version_count_refuses_string :
    compatible (.named "String") (nestedExpected .versionCount) = false := by
  -- The schema names Int at the position, so String is a mismatch.
  decide

-- Rust: schema_targets.rs RelationNames::lookup keys relative IDs by their set.
-- Two sets can reuse the same member number without sharing a lookup key.
theorem relative_keys_separate_sets (first second : String) (id : Int) (different : first ≠ second) :
    (first, id) ≠ (second, id) := by
  -- Equal keys would have equal first components, contrary to the premise.
  intro equal
  exact different (congrArg Prod.fst equal)

-- Rust: schema_targets.rs similarity_targets acquires only missing targets.
-- An owning collection's own field wins even when a chunk has a candidate.
def chunkTargetAllowed (ownField belongsToParent embedsField : Bool) : Bool :=
  !ownField && belongsToParent && embedsField

-- A chunk target can never shadow a field already on the parent.
theorem chunk_does_not_shadow_parent (belongsToParent embedsField : Bool) :
    chunkTargetAllowed true belongsToParent embedsField = false := by
  rfl

-- A chunk from another parent can never supply the selector's field.
theorem unrelated_chunk_excluded (embedsField : Bool) :
    chunkTargetAllowed false false embedsField = false := by
  rfl

-- Rust: variable_positions_disabled.rs Positions::selector_input uses the
-- argument's selected location, not the spelling of its generated type name.
def numericOrder (inline : Bool) (_wireName : String) (collection : String) : Ty :=
  if inline then .named "Ordering" else .list (.named (collection ++ "OrderArg"))

-- Identical wire names do not make collection and inline order types equal.
theorem inline_order_ignores_wire_collision (wireName collection : String) :
    numericOrder true wireName collection ≠ numericOrder false wireName collection := by
  simp [numericOrder]

-- Rust: Positions::input_field maps only registered commit field-name operators.
def commitFieldNamePosition (op : String) : Option Ty :=
  if op == "_eq" || op == "_neq" then some (.named "String")
  else if op == "_in" || op == "_nin" then some (.list (.named "String"))
  else none

-- A pattern comparison is not a position, regardless of the declaration.
theorem commit_field_name_has_no_pattern_position : commitFieldNamePosition "_like" = none := by
  rfl

-- A built-in filter input owns its name, even for a field it does not supply.
def preferBuiltin (builtin : Option (Option Ty)) (collection : Option Ty) : Option Ty :=
  builtin.getD collection

-- A colliding collection cannot add or replace a built-in filter position.
theorem builtin_filter_position_wins (position collection : Option Ty) :
    preferBuiltin (some position) collection = position := by
  rfl

-- Meta objects are traversed just like collection objects; name is String!
-- and includeDeprecated and nested inclusion directives are Boolean!.
-- Rust: variable_positions_disabled.rs Positions::field and Walk::selections.
theorem meta_positions_refuse_mismatches :
    compatible (.required (.named "Int")) (.required (.named "String")) = false ∧
    compatible (.required (.named "String")) (.required (.named "Boolean")) = false ∧
    compatible (.named "Boolean") (.required (.named "Boolean")) = false := by
  -- Distinct scalar names and missing non-null wrappers cannot fit.
  decide

end VariablePosition
