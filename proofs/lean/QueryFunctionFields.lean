import Lean

/-!
# Query function fields are virtual map entries

The story, in plain words. A document is a map from field names to optional
values. A function field has a value computed by a WASM transform, but that
value is not part of the document stored on disk. A read may add the computed
field to the in-memory map it returns. It must leave every stored field alone.
Writing through the normal document setter is refused for that field.
A read computes only the function fields its request references: a field
outside that scope is never set, so the document comes back as it was read.

A create's, an update's and an upsert's response reads the written document
back and computes the field from it, so the response is the virtual entry, not
a stored one. A collection gated by a policy computes only after permission
admits the document. A hidden document is never transformed, and an admitted
document's error still omits arbitrary guest text and stored values.

The immutable computation record uses AuthorizedFunctionFieldsHandle in
crates/engine/query/src/plan/function_field.rs: Arc on native, Rc on the
single-executor WASM target. Sharing changes neither the map nor admission.

Rust owner: crates/database/db/src/read/lensed/functions.rs
`apply_function_fields` and `apply_function_fields_authorized` (whose
redaction it picks from the collection's policy);
crates/engine/query/src/plan/permission_filter.rs `PermissionFilterNode::next`
(the one compute point on a gated collection, above the admission);
crates/engine/query/src/plan/mutation/response_fields.rs
`fill_response_function_fields`;
crates/building-blocks/document/src/document.rs `Document::set_virtual` and
`Document::set`. The Rust checks are
tools/integration-test/tests/testo/issues/t_3516.rs
function_fields_are_available_to_selection_filter_and_order,
function_fields_require_registered_transforms_and_are_read_only,
create_and_upsert_responses_answer_function_fields_of_their_document and
a_function_field_is_computed_only_for_documents_the_caller_may_read.
-/

namespace QueryFunctionFields

-- A document maps each field name to an optional natural-number value.
abbrev Doc := String → Option Nat

-- Setting a computed field changes only that field's entry.
def setComputed (doc : Doc) (field : String) (value : Nat) : Doc :=
  fun name => if name = field then some value else doc name

-- A stored field different from the computed field keeps its old value.
theorem setComputed_preserves_other (doc : Doc) (field other : String) (value : Nat)
    (h : other ≠ field) : setComputed doc field value other = doc other := by
  -- The conditional in `setComputed` chooses the old entry for `other`.
  simp [setComputed, h]

-- The computed field itself reads as the transform's output.
theorem setComputed_reads_value (doc : Doc) (field : String) (value : Nat) :
    setComputed doc field value field = some value := by
  -- The conditional in `setComputed` chooses the new value for `field`.
  simp [setComputed]

-- Applying the same computed value twice is the same as applying it once.
theorem setComputed_idempotent (doc : Doc) (field : String) (value : Nat) :
    setComputed (setComputed doc field value) field value = setComputed doc field value := by
  -- Both sides agree at the computed field and leave every other field alone.
  funext name
  by_cases h : name = field
  · simp [setComputed, h]
  · simp [setComputed, h]

-- The normal write predicate permits a field exactly when it is not computed.
def mayWrite (computed field : String) : Bool := decide (field ≠ computed)

-- A computed field is never writable through the normal setter.
theorem computed_not_writable (field : String) : mayWrite field field = false := by
  -- The predicate compares the field with itself.
  simp [mayWrite]

-- A different stored field remains writable.
theorem other_writable (computed field : String) (h : field ≠ computed) :
    mayWrite computed field = true := by
  -- The predicate's inequality is exactly the hypothesis.
  simp [mayWrite, h]

-- A read sets a computed field only when its request references the field.
def applyScoped (references : String → Bool) (doc : Doc) (field : String) (value : Nat) : Doc :=
  if references field then setComputed doc field value else doc

-- A field the request does not reference leaves the document unchanged.
theorem unreferenced_unchanged (references : String → Bool) (doc : Doc) (field : String)
    (value : Nat) (h : references field = false) :
    applyScoped references doc field value = doc := by
  -- The scope test is false, so the read keeps the document it read.
  simp [applyScoped, h]

-- A field the request references reads as the transform's output.
theorem referenced_reads_value (references : String → Bool) (doc : Doc) (field : String)
    (value : Nat) (h : references field = true) :
    applyScoped references doc field value field = some value := by
  -- The scope test is true, so the read sets the computed value.
  simp [applyScoped, h, setComputed]

-- A write's response is the virtual entry of the written document, not a
-- stored one: the value it carries is the transform's output for that
-- document's stored fields.
def writeResponse (doc : Doc) (field : String) (transform : Doc → Nat) : Doc :=
  setComputed doc field (transform doc)

-- A write's response reads the transform's output for the written document.
theorem writeResponse_reads_transform (doc : Doc) (field : String)
    (transform : Doc → Nat) : writeResponse doc field transform field = some (transform doc) := by
  -- The response sets the computed field to the transform's output.
  simp [writeResponse, setComputed]

-- A write's response leaves every stored field of the written document alone.
theorem writeResponse_preserves_stored (doc : Doc) (field other : String)
    (transform : Doc → Nat) (h : other ≠ field) :
    writeResponse doc field transform other = doc other := by
  -- The computed entry is the only one the response changes.
  simp [writeResponse, setComputed, h]

-- A gated collection redacts a mismatch's output: the error a caller sees
-- carries no stored value.
def gatedError (gated : Bool) (value : Nat) : Option Nat :=
  if gated then none else some value

-- A mismatch on a gated collection discloses no stored value.
theorem gatedError_discloses_nothing (value : Nat) : gatedError true value = none := by
  -- The gated branch drops the value.
  simp [gatedError]

-- An ungated collection's mismatch still names the offending value.
theorem ungatedError_names_value (value : Nat) : gatedError false value = some value := by
  -- The ungated branch keeps the value.
  simp [gatedError]

-- A gated read computes the field above the permission filter: the transform
-- of a document the caller may not read is never taken, so a transform that
-- fails on a hidden document cannot fail the request.
def admittedTransform (admitted : Bool) (doc : Doc) (transform : Doc → Option Nat) :
    Option Nat :=
  if admitted then transform doc else none

-- A hidden document's transform never reaches the request, so a transform that
-- would fail on it cannot fail the request.
theorem hiddenTransform_not_taken (doc : Doc) (transform : Doc → Option Nat) :
    admittedTransform false doc transform = none := by
  -- The permission filter's denial short-circuits the transform.
  simp [admittedTransform]

-- A predicate is the conjunction of its conditions, each of which reads the
-- stored document, a computed value, or both.
abbrev Condition := Doc → Bool

-- The predicate a list of conditions forms.
def allOf (conditions : List Condition) (doc : Doc) : Bool :=
  conditions.all (fun condition => condition doc)

-- Splitting a predicate into the conditions the scan applies and the ones that
-- wait for the computation keeps the predicate's result: every condition has to
-- hold, so evaluating some before the field is computed and the rest after
-- decides the same documents.
def partitionSplit (before : List Condition) (after : List Condition)
    (stored computed : Doc) : Bool :=
  allOf before stored && allOf after computed

-- The split of a conjunction decides exactly what the unsplit conjunction does.
theorem partition_preserves (before after : List Condition) (stored computed : Doc)
    (stable : ∀ condition ∈ before, condition stored = condition computed) :
    partitionSplit before after stored computed = allOf (before ++ after) computed := by
  -- Early conditions must be unaffected by adding computed values.
  have early : allOf before stored = allOf before computed := by
    induction before with
    | nil => rfl -- An empty early stage accepts both documents.
    | cons first rest ih =>
      have head := stable first (by simp) -- The first early condition is stable.
      have tail := ih (fun c h => stable c (by simp [h])) -- Every remaining one is too.
      simpa [allOf, head] using congrArg (fun b => first computed && b) tail
  -- Both stages now decide the full predicate on the computed document.
  unfold partitionSplit -- Keep the stage predicates folded for the rewrite.
  rw [early] -- Move only the stable early stage to the computed document.
  simp [allOf, List.all_append] -- Both halves now evaluate the same document.

-- A guest's stored input projects out joined, rendered and computed entries.
def storedInput (physical : String → Bool) (doc : Doc) : Doc :=
  fun name => if physical name then doc name else none

-- Altering a non-stored column cannot change the input passed to the guest.
theorem joined_input_unchanged (physical : String → Bool) (doc : Doc)
    (field : String) (value : Nat) (rendered : physical field = false) :
    storedInput physical (setComputed doc field value) = storedInput physical doc := by
  funext name -- Compare the projected documents one field at a time.
  by_cases same : name = field
  · subst name; simp [storedInput, rendered] -- The rendered field is excluded.
  · simp [storedInput, setComputed, same] -- All other stored entries are unchanged.

-- The field an `_alias` condition reads: the alias's selected field, or the
-- name itself when it is no alias.
def resolveAlias (aliases : String → Option String) (name : String) : String :=
  (aliases name).getD name

-- An `_alias` condition reads the value of the field the alias renames, so a
-- condition on an alias of a function field decides on the computed value just
-- as one on the field does.
theorem alias_reads_renamed_field (aliases : String → Option String) (name field : String)
    (h : aliases name = some field) : resolveAlias aliases name = field := by
  -- The alias resolves to the field its selection renames.
  simp [resolveAlias, h]

-- A conjunction of conjunctions decides what the flat list of all members
-- decides, so a nested conjunction can be split member by member after
-- flattening.
def flatten (groups : List (List Condition)) : List Condition :=
  groups.flatMap (fun group => group)

-- Flattening a nested conjunction keeps the predicate's result.
theorem flatten_preserves (groups : List (List Condition)) (doc : Doc) :
    allOf (flatten groups) doc = groups.all (fun group => allOf group doc) := by
  -- `allOf` over the flattened list is the conjunction of the groups' own
  -- conjunctions.
  simp [flatten, allOf, List.all_flatMap]

-- A disjunction is kept whole: splitting one of its members would require both
-- halves to hold, which the disjunction never asks.
theorem disjunction_not_split (left right : Condition) (doc : Doc)
    (hleft : left doc = true) (hright : right doc = false) :
    (left doc || right doc) ≠ (left doc && right doc) := by
  -- The disjunction holds through `left` while the conjunction does not.
  simp [hleft, hright]

-- Admission decides the run, the failure and the answer together: a run the
-- permission filter drops computes nothing, fails on nothing and answers
-- nothing, so a hidden document's transform can neither fail the request nor
-- be disclosed by it.
def admittedRun (admitted reference : Bool) (answer : Option Nat) : Bool × Option Nat :=
  if admitted /\ reference then (true, answer) else (false, none)

-- A hidden document is neither computed nor answered.
theorem hidden_neither_runs_nor_answers (reference : Bool) (answer : Option Nat) :
    admittedRun false reference answer = (false, none) := by
  -- The admission test is false, so the run and the answer are both empty.
  simp [admittedRun]

-- A request that does not reference the field neither runs nor answers it, so
-- a document it does not name is never published.
theorem unreferenced_neither_runs_nor_answers (admitted : Bool) (answer : Option Nat) :
    admittedRun admitted false answer = (false, none) := by
  -- The reference test is false, so the answer is withheld.
  simp [admittedRun]

-- An admitted, referenced document still runs and answers: the control case.
theorem admitted_runs_and_answers (answer : Option Nat) :
    admittedRun true true answer = (true, answer) := by
  -- Both tests hold, so the run and the answer are the given ones.
  simp [admittedRun]

-- The index may order candidates, but the page belongs to the rows remaining
-- after the computed predicate, including AVG's non-null condition.
def computedPage (rows : List (Option Nat)) (keep : Option Nat → Bool)
    (offset limit : Nat) : List (Option Nat) :=
  ((rows.filter keep).drop offset).take limit

theorem rejected_prefix_preserves_page (rows : List (Option Nat)) (keep : Option Nat → Bool)
    (offset limit : Nat) (first : Option Nat) (h : keep first = false) :
    computedPage (first :: rows) keep offset limit = computedPage rows keep offset limit := by
  simp [computedPage, h]

theorem null_preserves_average_page (rows : List (Option Nat)) (offset limit : Nat) :
    computedPage (none :: rows) Option.isSome offset limit =
      computedPage rows Option.isSome offset limit := by
  exact rejected_prefix_preserves_page rows Option.isSome offset limit none rfl

end QueryFunctionFields
