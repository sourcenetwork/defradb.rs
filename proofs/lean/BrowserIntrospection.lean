/-!
The browser must validate a whole document before executing its chosen query.
A missing directive value may use a default; an invalid supplied value may not.
Field nesting is independent of fragment nesting. Shared fragment bodies are
remembered, but a skipped occurrence must not suppress an included occurrence.
This models `runner/introspection_disabled.rs` and its `document` module,
and `query_parse/fragment_depth.rs` in `crates/engine/query/src`.
The fragment-depth recurrence below describes the browser check with inline
counting enabled; ordinary check_selected erases inline wrappers instead.
-/
namespace BrowserIntrospection
-- A condition is known exactly when its name is registered in the schema.
-- Positions::has_input_type keeps this immutable name list in its own lazy cell.
-- Reusing that list changes neither membership nor the scope of the schema.
def registeredCondition (names : List String) (name : String) : Bool :=
  -- This includes enum and input names, not only output objects.
  names.contains name
-- A registered input or enum cannot be mistaken for an unknown type.
theorem registered_condition_known (names : List String) (name : String)
    (registered : name ∈ names) : registeredCondition names name = true := by
  -- List membership and the executable membership test agree.
  simpa [registeredCondition] using registered
-- A relation contributes an input position only if its backing field exists.
def declaredPosition (declared relation : Bool) : Bool :=
  -- Relation naming does not create a field that the collection lacks.
  declared && relation
-- An absent field has no position even when its name resembles a relation ID.
theorem absent_relation_has_no_position (relation : Bool) :
    declaredPosition false relation = false := by
  -- The declaration guard wins before relation classification.
  rfl
-- A supplied directive value is absent, a Boolean, or an invalid value.
inductive Supplied where
  -- The request contains no entry for the variable.
  | absent
  -- The request contains a Boolean entry.
  | boolean (value : Bool)
  -- Null and values of another type are not Booleans.
  | invalid
-- Only an absent entry may inherit its declaration's default.
def resolve (supplied : Supplied) (fallback : Option Bool) : Option Bool :=
  -- Preserve a supplied Boolean and reject an invalid supplied value.
  match supplied with
  -- The request omitted this variable, so inheritance is allowed.
  | .absent => fallback
  -- This supplied value overrides any declaration default.
  | .boolean value => some value
  -- A supplied invalid value must remain an error.
  | .invalid => none
-- An invalid value never becomes valid through a default.
theorem invalid_never_defaults (fallback : Option Bool) :
    resolve .invalid fallback = none := by
  -- The invalid branch ignores the fallback.
  rfl
-- A supplied Boolean takes precedence over every possible default.
theorem supplied_wins (value : Bool) (fallback : Option Bool) :
    resolve (.boolean value) fallback = some value := by
  -- The supplied branch returns that value unchanged.
  rfl
-- An absent value uses exactly its default, including an absent default.
theorem absent_uses_default (fallback : Option Bool) :
    resolve .absent fallback = fallback := by
  -- Only this branch reads the fallback.
  rfl
-- A small selection tree captures fields, fragments and shared branches.
inductive Plan where
  -- A scalar selection contains no fragment.
  | leaf
  -- Entering a field does not enter a fragment.
  | field (child : Plan)
  -- Entering a spread or inline fragment adds one nesting level.
  | fragment (child : Plan)
  -- Both branches must respect the same depth limit.
  | branches (left right : Plan)
-- The longest fragment chain ignores field edges and keeps the deepest branch.
def depth : Plan → Nat
  -- A scalar contributes no spread or inline fragment.
  | .leaf => 0
  -- A field edge preserves the child's fragment depth.
  | .field child => depth child
  -- A fragment edge adds exactly one level.
  | .fragment child => depth child + 1
  -- Both branches count, even if one reaches an already shared body.
  | .branches left right => max (depth left) (depth right)
-- Adding fields never consumes the fragment budget.
theorem fields_do_not_count (child : Plan) : depth (.field child) = depth child := by
  -- The field case forwards its child's fragment depth.
  rfl
-- Adding a fragment consumes exactly one level.
theorem fragments_count (child : Plan) : depth (.fragment child) = depth child + 1 := by
  -- Named and inline fragments share this recurrence.
  rfl
-- A second, deeper path cannot be hidden by a previously visited path.
theorem deeper_branch_preserved (left right : Plan) :
    depth right ≤ depth (.branches left right) := by
  -- The maximum is at least either branch's depth.
  exact Nat.le_max_right _ _
-- A cache records an expanded fragment and its total expansion count together.
-- Rust: parser.rs parse_selection_to_selects owns one cache per root scope;
-- fragment_depth.rs check_selected validates depth before deduplication.
def remember (fragment : Nat) (seen : List Nat) (count : Nat) : List Nat × Nat :=
  -- A cache hit does no work; a miss adds one name and one expansion.
  if fragment ∈ seen then (seen, count) else (fragment :: seen, count + 1)
-- Expanding a fragment twice has the same result as expanding it once.
theorem remember_idempotent (fragment : Nat) (seen : List Nat) (count : Nat) :
    remember fragment (remember fragment seen count).1 (remember fragment seen count).2 =
      remember fragment seen count := by
  -- Either the first visit was already cached or its insertion makes the next one a hit.
  by_cases present : fragment ∈ seen <;> simp [remember, present]
-- Counting expansions never exceeds the number of recorded names.
theorem remembered_count_bounded (fragment : Nat) (seen : List Nat) (count : Nat)
    (bounded : count ≤ seen.length) :
    (remember fragment seen count).2 ≤ (remember fragment seen count).1.length := by
  -- A hit preserves the bound; a miss increments both sides once.
  by_cases present : fragment ∈ seen
  · simpa [remember, present] using bounded
  · simpa [remember, present] using Nat.succ_le_succ bounded
-- A skipped occurrence does not mark the fragment as expanded.
def includeFragment (included : Bool) (fragment : Nat) (seen : List Nat) (count : Nat) :=
  -- Only an included occurrence reaches the expansion cache.
  if included then remember fragment seen count else (seen, count)
-- Skipping a fragment leaves a later included visit exactly as it was.
theorem skipped_does_not_hide (fragment : Nat) (seen : List Nat) (count : Nat) :
    includeFragment true fragment (includeFragment false fragment seen count).1
      (includeFragment false fragment seen count).2 = remember fragment seen count := by
  -- The skipped occurrence changed neither the cache nor its count.
  rfl
-- A scalar field has no arguments and no child selections.
def scalarFieldValid (arguments children : Nat) : Bool := arguments == 0 && children == 0
-- A child selection makes a scalar field invalid regardless of its arguments.
theorem scalar_children_refused (arguments children : Nat) :
    scalarFieldValid arguments (children + 1) = false := by
  -- A positive child count cannot equal zero.
  simp [scalarFieldValid]
-- Operation selection can return only a name the document defines.
def choose (names : List String) (target : String) : Option String :=
  -- An unknown name is refused instead of selecting a different operation.
  if target ∈ names then some target else none
-- An unknown operation is always refused.
theorem unknown_operation_refused (names : List String) (target : String)
    (absent : target ∉ names) : choose names target = none := by
  -- The lookup's refusal branch follows from the absence proof.
  simp [choose, absent]
-- A name already seen in this document cannot be inserted again.
def insertFragment (seen : List String) (name : String) : Option (List String) :=
  if name ∈ seen then none else some (name :: seen)

-- Rejecting a repeated name prevents it from replacing the first body.
theorem repeated_fragment_refused (seen : List String) (name : String)
    (repeated : name ∈ seen) : insertFragment seen name = none := by
  simp [insertFragment, repeated]

-- Inserting a fresh name preserves uniqueness.
theorem fresh_fragment_preserves_uniqueness (seen : List String) (name : String)
    (unique : seen.Nodup) (fresh : name ∉ seen) :
    insertFragment seen name = some (name :: seen) ∧ (name :: seen).Nodup := by
  constructor
  · simp [insertFragment, fresh]
  · exact List.nodup_cons.mpr ⟨fresh, unique⟩

-- A field known to be a leaf accepts only an empty child selection.
-- An object or a field with no metadata does not fail this particular check.
def childShapeValid (knownLeaf : Bool) (children : Nat) : Bool :=
  !knownLeaf || children == 0

-- A nonempty selection cannot be attached to a known leaf.
theorem leaf_rejects_children (children : Nat) (nonempty : children ≠ 0) :
    childShapeValid true children = false := by
  simp [childShapeValid, nonempty]

-- This guard does not reject a leaf without children or an object with children.
theorem valid_child_shapes (children : Nat) :
    childShapeValid true 0 = true ∧ childShapeValid false children = true := by
  simp [childShapeValid]

-- Operation names use the same insertion contract as fragment names.
-- Rust: query_parse/parser.rs check_operation_names, before export planning or route classification.
-- An already declared name cannot be added to the selection table.
theorem repeated_operation_refused (seen : List String) (name : String)
    (repeated : name ∈ seen) : insertFragment seen name = none :=
  repeated_fragment_refused seen name repeated

-- Only inclusion directives on selections pass executable placement validation.
def directivePlacementValid (inclusion selection : Bool) : Bool :=
  inclusion && selection

-- A directive passes exactly when it is an inclusion directive on a selection.
theorem legal_directive_placement (inclusion selection : Bool) :
    directivePlacementValid inclusion selection = true ↔
      inclusion = true ∧ selection = true := by
  simp [directivePlacementValid]

-- An operation's references are its own direct references and those in the
-- fragment bodies transitively reached from that operation.
def operationUses (direct : List String) (reachable : List (List String)) (name : String) : Prop :=
  name ∈ direct ++ reachable.flatten

-- A reachable fragment's reference counts for the operation that reaches it.
theorem reachable_reference_counts (direct : List String) (reachable : List (List String))
    (body : List String) (name : String) (reaches : body ∈ reachable) (uses : name ∈ body) :
    operationUses direct reachable name := by
  -- The flattened summaries contain every reference in a reachable body.
  exact List.mem_append_right _ (List.mem_flatten.mpr ⟨body, reaches, uses⟩)

-- No declaration is marked used when its operation never references a variable.
theorem empty_operation_does_not_use_variables (name : String) :
    ¬ operationUses [] [] name := by
  simp [operationUses]

-- Built-in introspection type names participate in document validation even
-- though selecting an introspection field cannot deliver schema data.
def schemaFragmentKnown (ordinary introspectionType : Bool) : Bool :=
  ordinary || introspectionType

-- A built-in introspection fragment is recognized without collection metadata.
theorem schema_fragment_type_is_known : schemaFragmentKnown false true = true := by
  rfl

-- Declaration names are unique and every reference belongs to this operation.
def validVariableNames (declared references : List String) : Prop :=
  declared.Nodup ∧ ∀ name ∈ references, name ∈ declared

-- A reference cannot come from supplied values or another operation alone.
theorem accepted_reference_is_declared (declared references : List String)
    (valid : validVariableNames declared references) (name : String)
    (used : name ∈ references) : name ∈ declared := by
  exact valid.2 name used

-- Two declarations cannot supply conflicting defaults for one name.
theorem repeated_variable_refused (name : String) (rest references : List String)
    (repeated : name ∈ rest) : ¬ validVariableNames (name :: rest) references := by
  intro valid
  exact (List.nodup_cons.mp valid.1).1 repeated

-- The root classifier sees the fields of reachable fragments before inclusion.
def rootHasSchema (direct : Bool) (fragments : List Bool) (_included : Bool) : Bool :=
  direct || fragments.any id

-- A schema field in a reached fragment still gates a skipped occurrence.
theorem skipped_schema_root_still_gates (direct : Bool) (fragments : List Bool) :
    rootHasSchema direct (true :: fragments) false = true := by
  simp [rootHasSchema]

-- An inclusion directive has one if argument. A variable is checked later.
def inclusionShape (args : List (String × Bool)) : Bool :=
  match args with
  | [(name, validValueShape)] => name == "if" && validValueShape
  | _ => false

-- A second argument cannot be ignored to make a malformed directive valid.
theorem repeated_inclusion_argument_refused (a b : String × Bool) :
    inclusionShape [a, b] = false := by
  rfl

-- The root meta field names the object that contains scalar name.
def introspectionTypeNameLeaf (parent field : String) : Bool :=
  parent == "__Type" && field == "name"

-- Resolving the type object prevents selection under its scalar name.
theorem introspection_name_rejects_children (children : Nat) :
    childShapeValid (introspectionTypeNameLeaf "__Type" "name") (children + 1) = false := by
  simp [childShapeValid, introspectionTypeNameLeaf]

-- A width of zero is unlimited, otherwise exactly limit fields are allowed.
def rootWidthAllowed (limit width : Nat) : Prop := limit = 0 ∨ width ≤ limit

-- Filling the last slot is still a valid result.
theorem root_width_exactly_at_limit (limit : Nat) : rootWidthAllowed limit limit := by
  exact Or.inr (Nat.le_refl limit)

-- No included field breaches an unlimited root.
theorem zero_root_width_is_unlimited (width : Nat) : rootWidthAllowed 0 width := by
  exact Or.inl rfl

-- Only introspection uses the other operations' depth when deciding to run.
def depthFails (introspection selectedDeep otherDeep : Bool) : Bool :=
  selectedDeep || (introspection && otherDeep)

-- The browser's ordinary selected operation has the same scope as native.
theorem ordinary_depth_is_selected (selectedDeep otherDeep : Bool) :
    depthFails false selectedDeep otherDeep = selectedDeep := by
  simp [depthFails]

-- Treat a missing field as absent only in a complete field table.
def fieldKnownOrUnclassified (complete found : Bool) : Bool := !complete || found

-- An incomplete lookup must not reject a potentially valid field.
theorem incomplete_output_is_not_missing : fieldKnownOrUnclassified false false = true := by
  rfl

-- Only a complete lookup may reject an absent field.
theorem complete_output_rejects_missing : fieldKnownOrUnclassified true false = false := by
  rfl

-- Every operation after the first requires a name, as does the first if there is another.
def anonymousAllowed (operationCount : Nat) (hasAnonymous : Bool) : Prop :=
  hasAnonymous = false ∨ operationCount ≤ 1

-- One anonymous operation is valid, but two operations cannot include one.
theorem anonymous_requires_single_operation :
    anonymousAllowed 1 true ∧ ¬ anonymousAllowed 2 true := by
  simp [anonymousAllowed]

-- A directive name is unique within the one list on its selection.
theorem repeated_directive_not_unique (name : String) (names : List String)
    (seen : name ∈ names) : ¬ (name :: names).Nodup := by
  intro unique
  exact (List.nodup_cons.mp unique).1 seen

-- An operation's root, as the browser sees it.
inductive Root where
  -- A query operation.
  | query
  -- A mutation operation.
  | mutation
  -- A subscription operation.
  | subscription
-- The browser accepts a root `__typename` exactly where native does:
-- a mutation needs a collection, and Subscription has no `__typename`.
def rootTypenameAccepted (root : Root) (hasCollections : Bool) : Bool :=
  -- Decide by the operation's root.
  match root with
  -- Query always has `__typename`.
  | .query => true
  -- The Mutation root exists only when a collection does.
  | .mutation => hasCollections
  -- crates/engine/query/src/query_parse/parser.rs check_subscription_roots
  -- rejects this field before either build selects an operation.
  | .subscription => false
-- With no collections, a mutation is refused.
theorem mutation_without_collections_refused (root : Root) (h : root = .mutation) :
    rootTypenameAccepted root false = false := by
  -- Only the mutation case applies, and it yields the collection flag.
  subst h; rfl
-- `__typename` on Subscription is refused whatever the collections.
theorem subscription_typename_refused (hasCollections : Bool) :
    rootTypenameAccepted .subscription hasCollections = false := by
  -- The subscription branch is always false.
  rfl
-- With a collection, a mutation's `__typename` is accepted.
theorem mutation_with_collections_accepted :
    rootTypenameAccepted .mutation true = true := by
  -- The mutation branch returns the collection flag.
  rfl
end BrowserIntrospection
