/-!
A subscription's root must be scopeable to one changed document or commit.
Collection names may start with an underscore. Aggregates, encrypted query
roots and system selections do not have that subscription shape. This models
`root_shape` in `crates/engine/query/src/subscription.rs`, schema lookup in
`validate_select_collection` in `crates/engine/query/src/query_parse/validation.rs`,
the root walk in `crates/engine/query/src/subscription/root_fields.rs`,
and `selected_operation_is_subscription_with_limits` in
`crates/engine/query/src/subscription/operation_kind.rs`. Authorization still
decides whether an existing collection can be read.
-/
namespace SubscriptionRootOpen
-- Syntactic classes distinguished by the subscription parser.
inductive Root where
  -- A plain collection selection.
  | collection
  -- A legal collection whose name begins with an underscore.
  | underscoreCollection
  -- The _commits root scopes by commit CID rather than document ID.
  | commits
  -- A top-level COUNT, SUM, AVG, MIN or MAX.
  | aggregate
  -- A query-only system selection such as _cursor.
  | system
  -- An encrypted query root, which subscriptions do not expose.
  | encrypted
  -- GraphQL introspection is not a subscription selection.
  | introspection
  -- A vector similarity root belongs only to the query type.
  | similarity
  deriving DecidableEq
-- Collection and commit roots alone support subscription scoping.
def accepted : Root → Bool
  | .collection | .underscoreCollection | .commits => true
  | .aggregate | .system | .encrypted | .introspection | .similarity => false
-- A similarity query cannot open a live document subscription.
theorem similarity_refused : accepted .similarity = false := by
  -- Similarity has no per-document subscription scoping operation.
  rfl
-- Prefixing a legal collection name with an underscore does not change acceptance.
theorem underscore_is_collection : accepted .underscoreCollection = accepted .collection := by
  rfl
-- Encrypted query roots cannot silently become ordinary collection subscriptions.
theorem encrypted_refused : accepted .encrypted = false := by
  rfl
-- Every accepted root supports the document or commit scoping operation.
theorem accepted_has_scope (root : Root) (ok : accepted root = true) :
    root = .collection ∨ root = .underscoreCollection ∨ root = .commits := by
  cases root <;> simp_all [accepted]
end SubscriptionRootOpen

namespace SubscriptionRootOpen

-- The shape check does not establish that a named collection exists.
def opens (root : Root) (present : Bool) : Bool :=
  match root with
  -- Collection names require a successful schema lookup, regardless of prefix.
  | .collection | .underscoreCollection => present
  -- The commit root needs no collection lookup.
  | .commits => true
  -- Other shapes cannot open a subscription.
  | _ => false

-- A missing underscore-prefixed collection is refused just like any missing collection.
theorem unknown_collection_refused :
    opens .collection false = false ∧ opens .underscoreCollection false = false := by
  -- Both collection branches return the schema lookup result.
  exact ⟨rfl, rfl⟩

-- Existing underscore-prefixed collections remain valid.
theorem existing_underscore_opens : opens .underscoreCollection true = true := by
  -- A present schema entry admits the collection.
  rfl

-- The transport checks document cycles and named depth reaching root fields.
-- The ordinary query at SSE open validates any selections beneath a root.
def routesToStream (selectedSubscription acyclic : Bool) (rootCount namedDepth limit : Nat)
    (_semanticSuccess : Bool) : Bool :=
  -- Arity is checked before routing; semantic errors stay inside the selected stream.
  selectedSubscription && acyclic && decide (namedDepth ≤ limit) && decide (rootCount = 1)

-- A semantic error cannot change a subscription into a plain JSON request.
theorem semantic_error_stays_streamed : routesToStream true true 1 0 0 false = true := by
  -- One expanded root selects SSE even when its field is unsupported.
  rfl

-- Every invalid root count uses plain transport, regardless of semantic validation.
theorem invalid_root_count_stays_plain (count : Nat) (notOne : count ≠ 1)
    (selected acyclic semantic : Bool) (depth limit : Nat) :
    routesToStream selected acyclic count depth limit semantic = false := by
  -- The root-count guard is false for every non-singleton expansion.
  simp [routesToStream, notOne]

-- A cyclic fragment graph never selects SSE.
theorem cyclic_stays_plain (selected semantic : Bool) (count depth limit : Nat) :
    routesToStream selected false count depth limit semantic = false := by
  simp [routesToStream]

-- Too many named spreads above a root select the plain parse-error path.
theorem over_budget_stays_plain (selected acyclic semantic : Bool) (count depth limit : Nat)
    (over : limit < depth) : routesToStream selected acyclic count depth limit semantic = false := by
  simp [routesToStream, Nat.not_le.mpr over]

-- An inline fragment preserves the depth of its child selection.
def namedDepth (named _inline : Nat) : Nat := named

-- Any number of inline fragments leaves the single root within its budget.
theorem inline_stays_streamed (inline : Nat) :
    routesToStream true true 1 (namedDepth 0 inline) 0 false = true := by
  rfl

-- The missing subscription field uses the bare GraphQL lookup diagnostic.
def undefinedRoot (field : String) : String :=
  "Cannot query field \"" ++ field ++ "\" on type \"Subscription\"."

-- An unknown underscore name is not presented as a parser failure.
theorem unknown_underscore_message :
    undefinedRoot "_nope" = "Cannot query field \"_nope\" on type \"Subscription\"." := by
  rfl

-- After filtering by operation name, exactly one operation must remain.
def selectedKind : List Bool → Option Bool
  -- The one remaining operation supplies its subscription flag.
  | [kind] => some kind
  -- No operation or several operations cannot select a stream.
  | _ => none

-- Selection succeeds exactly for a singleton list, with that operation's kind.
theorem selected_kind_exactly_one (kinds : List Bool) (kind : Bool) :
    selectedKind kinds = some kind ↔ kinds = [kind] := by
  -- Empty, singleton and longer lists cover every possible filtered document.
  cases kinds with
  | nil => simp [selectedKind]
  | cons first rest =>
    -- A second operation makes the request ambiguous, even with the same name.
    cases rest <;> simp [selectedKind]

-- Two matching operations never select a stream, regardless of their kinds.
theorem ambiguous_operations_refused (first second : Bool) (rest : List Bool) :
    selectedKind (first :: second :: rest) = none := by
  -- The non-singleton branch refuses every suffix.
  rfl

end SubscriptionRootOpen
