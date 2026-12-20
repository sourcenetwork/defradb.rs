/-!
A Postgres client asks for metadata. A word in a comment must not hijack a
collection query, and a catalog statement without a supported plan must not
run. Once a plan exists, a column alias changes the label, not the data.
The client may also ask to skip some rows before taking a short page.

This boundary model starts with the parser's recognition and support decisions.
It checks dispatch, column-local Boolean binding, missing-value placement,
the size of a filtered page, and which slots an encoded row uses under its
labels. It does not model SQL parsing, comparisons of present values or sorting.
Rust: crates/database/pg-compat/src/bridge/catalog.rs catalog_statement,
CatalogPlan::schema and CatalogPlan::apply; encode.rs encode_planned_rows.
For ordinary SQL: bridge/expr.rs typed_graphql_value; handler/query_join/predicate.rs
filters; bridge/dml.rs translate_upsert; handler/query_set_ops.rs
translate_set_arm.
-/
namespace PgCatalogSupportedPlan -- Keep these names local to this model.

inductive Classification where -- A statement has one of three destinations.
  | planned -- Run the metadata plan.
  | unsupported -- Refuse this metadata request.
  | ordinary -- Translate ordinary SQL.

def classify (catalog supported : Bool) : Classification := -- Choose the destination.
  if catalog then -- Only actual catalog references are special.
    if supported then .planned else .unsupported -- Never guess an answer.
  else .ordinary -- User SQL stays user SQL.

-- A lookalike without a catalog reference always takes the user SQL path.
theorem lookalike_is_ordinary (supported : Bool) : -- Support does not matter here.
    classify false supported = .ordinary := by -- This is not a catalog reference.
  rfl -- The outer test goes straight to ordinary SQL.

-- Real catalog statements run their plan or are refused, never user SQL.
theorem catalog_dispatch (supported : Bool) : -- Cover both possible support decisions.
    classify true supported = (if supported then .planned else .unsupported) := by -- Only two paths remain.
  rfl -- The outer test selects the catalog branch.

inductive Bound where -- The same parameter spelling has two possible meanings.
  | boolean (value : Bool) -- Compare a Boolean column to a Boolean.
  | text (value : String) -- Retain the text of a text column.

def bind (isBool : Bool) (value : Bool) : Bound := -- Start with a true or false parameter.
  if isBool then .boolean value else .text (toString value) -- Only this field decides.

-- Reusing one value in a Boolean and a text column always gives different types.
theorem binding_follows_input (value : Bool) : -- Both truth values obey this rule.
    bind true value ≠ bind false value := by -- A query-wide choice cannot represent both.
  simp [bind] -- The constructors for Boolean and text are distinct.

def missingFirst (descending : Bool) (placement : Option Bool) : Bool := -- Decide the missing slot's position.
  placement.getD descending -- An explicit position wins; descending defaults to first.

-- An explicit NULLS FIRST or LAST wins regardless of sort direction.
theorem placement_overrides_direction (descending first : Bool) : -- Cover both directions and placements.
    missingFirst descending (some first) = first := by -- Use the stated placement.
  rfl -- The option holds a value, so its default is unused.

structure Output where -- The statement binds each requested column once.
  output : String -- This is the label the client sees.
  slot : String -- This is where the producer put the value.

structure Plan where -- Keep just the parts needed to project and page the answer.
  projection : List Output -- Order and duplicates matter.
  offset : Nat -- No offset means zero.
  limit : Option Nat -- No limit means take everything left.

def schema (plan : Plan) : List String := -- Describe needs no sample row.
  plan.projection.map Output.output -- Read labels in statement order.

def project (plan : Plan) (row : String → String) : List (String × String) := -- A row gives text for each slot.
  plan.projection.map fun col => (col.output, row col.slot) -- Pair the alias with its source value.

-- Each encoded row has the described labels and reads the requested slots, even with aliases.
theorem plan_schema_is_projection (plan : Plan) (row : String → String) : -- Any binding and producer work.
    (project plan row).map Prod.fst = schema plan ∧ -- The labels match Describe.
    (project plan row).map Prod.snd = plan.projection.map (fun col => row col.slot) := by -- The values follow slots.
  simp [project, schema, List.map_map, Function.comp_def] -- Split each pair into its label and value.

def window (plan : Plan) (rows : List α) : List α := -- Start with the sorted survivors.
  let rest := rows.drop plan.offset -- Skip the offset before counting the page.
  match plan.limit with -- Is there a cap?
  | some limit => rest.take limit -- Stop at the cap or the end.
  | none => rest -- Return the whole remaining suffix.

-- A page has no more rows than remain after the offset, even if it skips past the end.
theorem window_is_short (plan : Plan) (rows : List α) : -- Include empty lists and zero limits.
    (window plan rows).length ≤ rows.length - plan.offset := by -- Subtraction stops at zero.
  cases h : plan.limit with -- Check both kinds of page.
  | none => simp [window, h] -- Dropping the offset leaves exactly the suffix.
  | some n => simp [window, h, List.length_take, Nat.min_le_right] -- Taking a prefix cannot lengthen it.

-- A filter cannot increase the number of rows.
theorem filter_is_subset (keep : α → Bool) (rows : List α) : -- Allow any predicate.
    (rows.filter keep).length ≤ rows.length := by -- Count the surviving rows.
  exact List.length_filter_le keep rows -- Filtering only removes elements.

-- Every statement has a destination.
theorem one_classification (c : Classification) : -- Consider any classification.
    c = Classification.planned ∨ c = Classification.unsupported ∨ -- It is planned, refused,
      c = Classification.ordinary := by -- or ordinary SQL.
  cases c with -- Check each possible constructor.
  | planned => exact Or.inl rfl -- The first alternative holds.
  | unsupported => exact Or.inr (Or.inl rfl) -- The second alternative holds.
  | ordinary => exact Or.inr (Or.inr rfl) -- The third alternative holds.

-- A planned statement cannot also be refused or sent to the ordinary translator.
theorem planned_is_not_refused (c : Classification) (h : c = Classification.planned) : -- Assume a plan exists.
    c ≠ Classification.unsupported ∧ c ≠ Classification.ordinary := by -- Both other destinations are excluded.
  subst h -- Replace the classification with the known plan.
  exact ⟨by simp, by simp⟩ -- Different constructors cannot be equal.

-- Rust: handler/query_join/predicate.rs PredicateScope::resolve and query_join/bind.rs
-- Column::find and Column::resolve. A source number identifies one table occurrence.
-- Each input list contains the matching slots, in FROM order, before type hints.
inductive Resolution where -- A name can fail in three different ways.
  | unknownTable -- No table has that qualifier.
  | unknownField -- No field on the chosen table has that name.
  | ambiguous -- At least two inputs match.
  | found (slot : Nat) -- Only this input owns the field.

def resolve (slots : List Nat) (hasField : Nat → Bool) (missing : Resolution) : Resolution := -- Check owners first.
  match slots with -- Look at no more than two owners.
  | [] => missing -- The caller knows whether we sought a table or a field.
  | [i] => if hasField i then .found i else .unknownField -- Validate the field after choosing a table.
  | _ :: _ :: _ => .ambiguous -- Never pick the first of several candidates.

def qualified (aliases tables : List Nat) (hasField : Nat → Bool) : Resolution := -- Resolve a prefixed name.
  resolve (if aliases.isEmpty then tables else aliases) hasField .unknownTable -- Aliases take priority.

-- Two owners always cause an error, even if only one has a scalar type hint.
theorem ambiguous_before_hints (a b : Nat) (rest : List Nat) (fields : Nat → Bool) (missing : Resolution) : -- Any suffix is allowed.
    resolve (a :: b :: rest) fields missing = .ambiguous := by -- No choice of fields can hide a duplicate.
  rfl -- The two-owner branch decides immediately.

-- A unique alias hides all collection names, even if the alias lacks the field.
theorem alias_wins (a : Nat) (tables : List Nat) (fields : Nat → Bool) : -- Any number of tables can share the name.
    qualified [a] tables fields = (if fields a then .found a else .unknownField) := by -- Only the alias matters.
  rfl -- The nonempty alias list is used unchanged.

-- A bare name binds precisely when one source owns it.
theorem bare_owner (owners : List Nat) (i : Nat) : -- Owners already passed the field lookup.
    resolve owners (fun _ => true) .unknownField = .found i ↔ owners = [i] := by -- A hint cannot invent a match.
  cases owners with -- Separate the empty and nonempty lists.
  | nil => simp [resolve] -- A missing name never binds.
  | cons a tail => cases tail <;> simp [resolve] -- Only a singleton returns its slot.

-- Rust: bridge/params.rs parameter_literal. A regclass operand names a relation,
-- not a numeric limit. This models literal kind, not SQL escaping or parsing.
inductive Literal where -- Remember whether the parser will see a name or number.
  | quoted (text : String) -- A table name keeps every digit.
  | bare (digits : String) -- A window count can remain numeric.

def literal (table numeric : Bool) (value : String) : Literal := -- Select the SQL token kind.
  if numeric && !table then .bare value else .quoted value -- Table context overrides numeric spelling.

-- Numeric-looking relation names survive text binding unchanged.
theorem regclass_is_text (numeric : Bool) (value : String) : -- Both kinds of spelling are covered.
    literal true numeric value = .quoted value := by -- The result retains the complete string.
  simp [literal] -- The table flag blocks the bare branch.

-- Rust: crates/database/pg-compat/src/bridge/join.rs apply_outer_page.
-- A surrounding OFFSET consumes the inner page before its own LIMIT applies.
def remaining (inner : Option Nat) (skip : Nat) (outer : Option Nat) : Option Nat := -- None means no cap.
  match inner, outer with -- Combine only bounds actually supplied by the client.
  | none, limit => limit -- An unbounded input has no finite length to subtract from.
  | some count, none => some (count - skip) -- Natural subtraction stops at zero.
  | some count, some limit => some (min (count - skip) limit) -- Apply the smaller bound.

-- An offset never invents a limit where neither query supplied one.
theorem offset_unbounded (skip : Nat) : remaining none skip none = none := by
  rfl -- No sentinel value is involved.

-- An outer page cannot return rows already consumed from an inner one.
theorem offset_bounded (count skip limit : Nat) :
    remaining (some count) skip (some limit) = some (min (count - skip) limit) := by
  rfl -- The cap is applied after skipping.

end PgCatalogSupportedPlan -- End of the catalog model.
