-- Model of the DefraDB sagax query bridge lowering, deletion flag preservation,
-- bounded page chunking, multi-operation GraphQL cache gating, and PINC event queue bounds.
-- crates/engine/query/src/fetcher.rs defines RawDocEntry, RawDocStream, RAW_PAGE_MAX_DOCS.
-- crates/engine/query/src/sagax_bridge/exec.rs drives run_prepared_stream.
-- crates/engine/query/src/sagax_bridge/mod.rs bounds PincPlanDisseminator and SagaxRuntime.
-- crates/engine/query/src/runner/executor.rs gates the GraphQL fast cache on operation_name.
namespace SagaxBridgeLowering

-- Explicit storage metadata carried with each streamed raw document entry.
structure StorageDocMeta where
  -- Explicit deletion bit read from collection deletion markers.
  storageDeleted : Bool
  -- Whether the public docID was eagerly fetched for this scan.
  hasEagerDocId : Bool

-- Buggy rule that derived the deleted bit from an absent eager docID.
def inferDeletedBuggy (showDeleted : Bool) (m : StorageDocMeta) : Bool :=
  showDeleted && !m.hasEagerDocId

-- Fixed rule that forwards the explicit storage deletion marker unchanged.
def forwardDeletedExplicit (m : StorageDocMeta) : Bool :=
  m.storageDeleted

-- A live document without an eager docID is never marked deleted by forwardDeletedExplicit.
theorem live_doc_never_marked_deleted_without_doc_id :
    forwardDeletedExplicit { storageDeleted := false, hasEagerDocId := false } = false := by
  -- Both fields are concrete booleans, so definition unfolding computes false.
  rfl

-- Contrast: the buggy rule misclassifies that same live document when showDeleted is true.
theorem buggy_rule_misclassifies_live_doc :
    inferDeletedBuggy true { storageDeleted := false, hasEagerDocId := false } = true := by
  -- When eager docID lookup is skipped, !false is true, falsely flipping deleted to true.
  rfl

-- A deleted document stays marked deleted even if docID happens to be fetched.
theorem deleted_doc_preserved_with_doc_id :
    forwardDeletedExplicit { storageDeleted := true, hasEagerDocId := true } = true := by
  -- The explicit storage bit propagates regardless of docID resolution mode.
  rfl

-- Compute how many docs a bounded page pulls given remaining docs and page cap.
def boundedPageCount (remaining maxDocs : Nat) : Nat :=
  min remaining (max maxDocs 1)

-- Any pulled page respects the positive cap bound.
theorem bounded_page_docs_le_cap (remaining maxDocs : Nat) :
    boundedPageCount remaining maxDocs <= max maxDocs 1 := by
  -- Minimum of two natural numbers is never greater than its right argument.
  exact Nat.min_le_right remaining (max maxDocs 1)

-- Minimal model of a GraphQL request key attributes checked before caching by query text.
structure CacheGateInput where
  -- Whether an explicit operation name was supplied (for multi-operation documents).
  hasOperationName : Bool
  -- Whether request variables were supplied.
  hasVariables : Bool
  -- Whether pre-parsed AST was supplied.
  hasPreParsed : Bool
  -- Whether filter shape checks are enabled.
  checksFilterShapes : Bool

-- Predicate controlling lookup and insertion in the raw-text GraphQL cache.
def isQueryTextCacheEligible (inp : CacheGateInput) : Bool :=
  !inp.hasOperationName && !inp.hasVariables && !inp.hasPreParsed && !inp.checksFilterShapes

-- Any request specifying an operation name bypasses the query-text-only cache key.
theorem multi_op_never_aliases_cache (inp : CacheGateInput)
    (hOp : inp.hasOperationName = true) :
    isQueryTextCacheEligible inp = false := by
  -- Substituting hasOperationName = true reduces !true to false immediately.
  simp [isQueryTextCacheEligible, hOp]

-- Abstract model of the bounded PINC event queue state (count and bytes).
structure PincQueueState where
  count : Nat
  bytes : Nat
  maxCount : Nat
  maxBytes : Nat
  deriving Repr

-- Well-formedness invariant: queued count and bytes stay within caps.
def PincQueueState.withinCaps (q : PincQueueState) : Prop :=
  q.count <= q.maxCount /\ q.bytes <= q.maxBytes

-- Draining the bounded PINC queue resets both counters to zero while preserving cap bounds.
theorem pinc_queue_preserves_bounds (q : PincQueueState) :
    PincQueueState.withinCaps { q with count := 0, bytes := 0 } := by
  -- Zero is at most every natural number capacity bound.
  exact ⟨Nat.zero_le q.maxCount, Nat.zero_le q.maxBytes⟩

-- Enqueuing one event into an empty-or-roomy queue within capacity stays within bounds.
theorem pinc_queue_push_preserves_bounds (q : PincQueueState) (evBytes : Nat)
    (hCount : q.count + 1 <= q.maxCount)
    (hBytes : q.bytes + evBytes <= q.maxBytes) :
    PincQueueState.withinCaps { q with count := q.count + 1, bytes := q.bytes + evBytes } := by
  -- Both inequalities follow directly from the admission guard hypotheses.
  exact ⟨hCount, hBytes⟩

-- What a filter says about one document: it holds, it does not hold, or it has no answer
-- because a field it compares is null.
inductive FilterAnswer where
  -- The filter holds for the document.
  | holds
  -- The filter does not hold for the document.
  | fails
  -- A compared field is null, so the filter has no answer.
  | unknown

-- DefraDB's `_not`, as the existing engine answers it: a child that holds gives false, and a
-- child that fails or has no answer gives true. The result says whether the document is kept.
def notTwoValued (child : FilterAnswer) : Bool :=
  -- Look at the child's answer.
  match child with
  -- The child holds, so `_not` drops the document.
  | FilterAnswer.holds => false
  -- The child fails, so `_not` keeps the document.
  | FilterAnswer.fails => true
  -- The child has no answer, so `_not` keeps the document.
  | FilterAnswer.unknown => true

-- The earlier lowering in lower.rs lower_filter_expr: `IsNull(child) OR NOT child`.
-- It reads the child twice, so every nested `_not` doubles the expression.
def notByNullOrNegation (child : FilterAnswer) : Bool :=
  -- The left side is true exactly when the child has no answer.
  (match child with | FilterAnswer.unknown => true | _ => false) ||
  -- The right side is true exactly when the child fails.
  (match child with | FilterAnswer.fails => true | _ => false)

-- The lowering now: `CASE WHEN child THEN false ELSE true`. It reads the child once.
def notByCase (child : FilterAnswer) : Bool :=
  -- Only a child that holds takes the WHEN arm.
  match child with
  -- The WHEN arm gives false.
  | FilterAnswer.holds => false
  -- Every other answer, null included, falls to the ELSE arm, which gives true.
  | _ => true

-- The CASE form keeps exactly the documents DefraDB's `_not` keeps, and exactly the documents
-- the earlier form kept, for every answer the child can give.
theorem not_case_matches_two_valued (child : FilterAnswer) :
    notByCase child = notTwoValued child ∧ notByCase child = notByNullOrNegation child := by
  -- There are three answers; each side computes to the same boolean in every one.
  cases child <;> exact ⟨rfl, rfl⟩

-- How many expression nodes `_not` nested `depth` deep takes with the CASE form: one node for the
-- innermost comparison, and three more (the CASE and its two constants) for each `_not`.
def caseNodes : Nat → Nat
  -- No `_not`: just the comparison.
  | 0 => 1
  -- One more `_not`: the child once, plus the CASE and its two constants.
  | depth + 1 => caseNodes depth + 3

-- The CASE form grows by a fixed amount per level, so nesting cannot blow the plan up.
theorem case_nodes_linear (depth : Nat) : caseNodes depth = 3 * depth + 1 := by
  -- Go level by level.
  induction depth with
  -- With no `_not` there is one node, and 3 * 0 + 1 is one.
  | zero => rfl
  -- One more level adds three nodes to a count that was already 3 * n + 1.
  | succ n ih => unfold caseNodes; omega

-- What a query does with one field, as lower.rs asks for its scan slot.
inductive ColumnUse where
  -- The query only returns the field (`ScanColumns::add_returned`).
  | returned
  -- The query filters, sorts, groups or aggregates on it (`ScanColumns::add_compared`).
  | compared

-- Whether a plan may read the field for that use. `returnedOnly` is dialect.rs `returned_only`,
-- which binding.rs `CollectionBinding::compared_field` asks: true for a `DateTime`, false for
-- every other kind a plan can read.
def mayUseColumn (returnedOnly : Bool) (use : ColumnUse) : Bool :=
  -- Look at what the query does with the field.
  match use with
  -- Returning a field copies its stored text, which is what the existing engine answers too.
  | ColumnUse.returned => true
  -- Comparing is allowed only for a field whose stored form sorts as its value does.
  | ColumnUse.compared => !returnedOnly

-- A time as DefraDB stores it: the clock reading it was written with, and how far that clock is
-- ahead of UTC. Both are in minutes.
structure StoredTime where
  -- What the clock showed; the stored text starts with it, so text order looks at it first.
  clock : Int
  -- How many minutes that clock is ahead of UTC.
  offset : Int

-- The moment a stored time names, in UTC minutes. The existing engine's filters compare it.
def StoredTime.moment (t : StoredTime) : Int :=
  -- Take the offset off the clock reading.
  t.clock - t.offset

-- Text order and time order disagree: 00:30 at one hour ahead of UTC is an earlier moment than
-- 00:00 UTC, yet its text sorts after it. This is why a plan never compares a stored time.
theorem stored_time_text_order_is_not_time_order :
    ∃ a b : StoredTime, a.moment < b.moment ∧ b.clock < a.clock := by
  -- The two times above, with both comparisons worked out by calculation.
  exact ⟨⟨30, 60⟩, ⟨0, 0⟩, by decide, by decide⟩

-- Promise: a query that compares a `DateTime` is never lowered through that field, and a query
-- that only returns one is not turned away because of it.
theorem date_is_returned_never_compared :
    mayUseColumn true ColumnUse.compared = false ∧
    mayUseColumn true ColumnUse.returned = true := by
  -- Both sides compute to the stated boolean.
  exact ⟨rfl, rfl⟩

-- Abstract filter tree matching `point_id_in_conditions` in `crates/engine/query/src/plan/scan.rs`
-- and index selection in `crates/engine/query/src/sagax_bridge/lower.rs`.
inductive FilterShape where
  -- Direct `_docID: {_eq: "..."}` predicate.
  | docIdEq
  -- Conjunction `_and: [f1, ..., fn]`.
  | conj (children : List FilterShape)
  -- Disjunction `_or` whose branches can be served by secondary indexes (`or_filter_to_index_scan`).
  | indexedOr
  -- Equality/range predicate served by a secondary index (`select_best_index`).
  | indexedField
  -- Any other predicate (unindexed scalar, `_not`, non-indexed `_or`, etc.).
  | other

mutual
  -- Mirrors `point_id_in_conditions`: recursively checks whether a filter narrows to an exact
  -- `_docID` via `_eq`, descending only through `_and` (`conj`).
  def hasPointDocId : FilterShape → Bool
    | FilterShape.docIdEq => true
    | FilterShape.conj children => hasPointDocIdList children
    | FilterShape.indexedOr => false
    | FilterShape.indexedField => false
    | FilterShape.other => false

  -- Checks whether any conjunct in a `_and` list narrows to an exact `_docID`.
  def hasPointDocIdList : List FilterShape → Bool
    | [] => false
    | c :: cs => hasPointDocId c || hasPointDocIdList cs
end

-- If any element of a conjunction list satisfies `hasPointDocId`, the list check returns true.
theorem has_point_doc_id_list_of_mem {children : List FilterShape} {child : FilterShape}
    (hMem : child ∈ children) (hPoint : hasPointDocId child = true) :
    hasPointDocIdList children = true := by
  induction children with
  | nil => cases hMem
  | cons c cs ih =>
    cases hMem with
    | head => simp [hasPointDocIdList, hPoint]
    | tail _ hTail => simp [hasPointDocIdList, ih hTail]

-- Structural witness that a filter tree contains `docIdEq` at the root or nested at arbitrary
-- depth inside `_and` conjunctions (`conj`).
inductive ContainsConjDocId : FilterShape → Prop where
  | root : ContainsConjDocId FilterShape.docIdEq
  | inConj {children : List FilterShape} {child : FilterShape} :
      child ∈ children → ContainsConjDocId child → ContainsConjDocId (FilterShape.conj children)

-- Any filter containing a conjunctive `docIdEq` at any `_and` depth is detected by `hasPointDocId`.
theorem contains_conj_doc_id_implies_has_point_doc_id {f : FilterShape}
    (h : ContainsConjDocId f) : hasPointDocId f = true := by
  induction h with
  | root => rfl
  | inConj hMem _ ih => exact has_point_doc_id_list_of_mem hMem ih

-- Query shapes handled by `crates/engine/query/src/sagax_bridge/lower.rs`.
inductive QueryShape where
  -- Flat select (`lower_flat_select`).
  | flat (filter : Option FilterShape)
  -- Top-level scalar aggregate (`lower_top_level_aggregate`) carrying `target.filter`.
  | topLevelAggregate (targetFilter : Option FilterShape)
  -- Grouped select (`lower_group_by`).
  | groupBy (filter : Option FilterShape)

-- The filter inspected by the lowering gate and index selector for each query shape.
def QueryShape.effectiveFilter : QueryShape → Option FilterShape
  | QueryShape.flat f => f
  | QueryShape.topLevelAggregate tf => tf
  | QueryShape.groupBy f => f

-- Whether a query shape can fall back to an ordering index when no filter index matches.
def QueryShape.supportsOrderingIndex : QueryShape → Bool
  | QueryShape.flat _ => true
  | QueryShape.topLevelAggregate _ => false
  | QueryShape.groupBy _ => true

-- Lowering outcome of `lower_select` / `lower_top_level_aggregate` / `lower_group_by`.
inductive LoweringOutcome where
  -- Declined by sagax (`Ok(None)`), returning control to `execute_select_attempt`
  -- (`crates/engine/query/src/runner/query/select.rs`).
  | deferToPlanner
  -- Lowered to an indexed `RawIndexStream`.
  | loweredIndexScan
  -- Lowered to a `RawCollectionStream`.
  | loweredCollectionScan
  deriving DecidableEq

-- Inputs to the sagax lowering decision (`crates/engine/query/src/sagax_bridge/lower.rs`).
structure LoweringInput where
  shape : QueryShape
  hasDocIds : Bool
  showDeleted : Bool
  supportsIndexQueries : Bool
  hasIndexes : Bool
  hasOrderingIndex : Bool

-- Decision function modelling `lower_select`, `lower_top_level_aggregate`, `lower_group_by`,
-- and `select_index_plan` in `crates/engine/query/src/sagax_bridge/lower.rs`.
def decideLowering (inp : LoweringInput) : LoweringOutcome :=
  let filter := inp.shape.effectiveFilter
  let isPointDocId := filter.map hasPointDocId |>.getD false
  if inp.hasDocIds || (!inp.showDeleted && isPointDocId) then
    LoweringOutcome.deferToPlanner
  else if inp.supportsIndexQueries && !inp.showDeleted && inp.hasIndexes then
    match filter with
    | some FilterShape.indexedField => LoweringOutcome.loweredIndexScan
    | some FilterShape.indexedOr => LoweringOutcome.deferToPlanner
    | _ =>
      if inp.hasOrderingIndex && inp.shape.supportsOrderingIndex then
        LoweringOutcome.loweredIndexScan
      else
        LoweringOutcome.loweredCollectionScan
  else
    LoweringOutcome.loweredCollectionScan

-- Promise: any live query (flat select, top-level aggregate, or groupBy) whose effective filter
-- contains a conjunctive `_docID: {_eq}` at any `_and` nesting depth is declined by sagax
-- lowering (`deferToPlanner`) rather than lowered to a streaming scan.
theorem point_doc_id_filter_never_lowers_to_scan (inp : LoweringInput) (f : FilterShape)
    (hLive : inp.showDeleted = false)
    (hFilter : inp.shape.effectiveFilter = some f)
    (hDocId : ContainsConjDocId f) :
    decideLowering inp = LoweringOutcome.deferToPlanner := by
  have hPoint := contains_conj_doc_id_implies_has_point_doc_id hDocId
  simp [decideLowering, hLive, hFilter, hPoint]

-- Top-level aggregate routing in `execute_select_attempt`
-- (`crates/engine/query/src/runner/query/select.rs`) once sagax lowering defers.
inductive TopLevelAggregateRoute where
  -- Routed to `execute_top_level_aggregate_with_planner`, where `ScanNode::point_id_for`
  -- issues a validated `get_by_ids` point read for exact `_docID: {_eq}` filters.
  | planner
  -- Routed to `execute_top_level_aggregate` (unvalidated `fetcher.get_all` scan).
  | fullScan
  deriving DecidableEq

-- Decision function modelling the top-level aggregate routing branch in
-- `execute_select_attempt` (`crates/engine/query/src/runner/query/select.rs`).
def routeTopLevelAggregate (inp : LoweringInput) (hasRelationFilter isChunk : Bool)
    (targetFilter : Option FilterShape) : TopLevelAggregateRoute :=
  let canUseIndex := inp.supportsIndexQueries && inp.hasIndexes && targetFilter.isSome
  let isPointRead := !inp.showDeleted && (targetFilter.map hasPointDocId |>.getD false)
  if hasRelationFilter || canUseIndex || isPointRead || isChunk then
    TopLevelAggregateRoute.planner
  else
    TopLevelAggregateRoute.fullScan

-- Promise: a live top-level aggregate whose target filter contains a conjunctive `_docID: {_eq}`
-- at any `_and` depth both defers out of sagax lowering and routes to the planner (not the
-- unvalidated full scan), whether or not the collection defines any secondary indexes.
theorem top_level_aggregate_point_doc_id_routes_to_planner (inp : LoweringInput)
    (f : FilterShape) (hasRelationFilter isChunk : Bool)
    (hShape : inp.shape = QueryShape.topLevelAggregate (some f))
    (hLive : inp.showDeleted = false)
    (hDocId : ContainsConjDocId f) :
    decideLowering inp = LoweringOutcome.deferToPlanner ∧
      routeTopLevelAggregate inp hasRelationFilter isChunk (some f) =
        TopLevelAggregateRoute.planner := by
  have hPoint := contains_conj_doc_id_implies_has_point_doc_id hDocId
  refine ⟨?_, ?_⟩
  · exact point_doc_id_filter_never_lowers_to_scan inp f hLive
      (by simp [hShape, QueryShape.effectiveFilter]) hDocId
  · simp [routeTopLevelAggregate, hLive, hPoint]

-- Promise: a live top-level aggregate with an indexed `_or` target filter never drops to an
-- unindexed collection scan when index queries are supported and the collection has indexes.
theorem top_level_aggregate_indexed_or_never_collection_scans (inp : LoweringInput)
    (hShape : inp.shape = QueryShape.topLevelAggregate (some FilterShape.indexedOr))
    (hLive : inp.showDeleted = false)
    (hIdxSupport : inp.supportsIndexQueries = true)
    (hHasIdx : inp.hasIndexes = true) :
    decideLowering inp ≠ LoweringOutcome.loweredCollectionScan := by
  cases hDoc : inp.hasDocIds <;>
    simp [decideLowering, QueryShape.effectiveFilter, hasPointDocId,
      hShape, hLive, hIdxSupport, hHasIdx, hDoc]

-- Promise: a live `groupBy` query with an indexed filter never drops to an unindexed
-- collection scan when index queries are supported and the collection has indexes.
theorem group_by_indexed_filter_never_collection_scans (inp : LoweringInput)
    (hShape : inp.shape = QueryShape.groupBy (some FilterShape.indexedField))
    (hLive : inp.showDeleted = false)
    (hIdxSupport : inp.supportsIndexQueries = true)
    (hHasIdx : inp.hasIndexes = true) :
    decideLowering inp ≠ LoweringOutcome.loweredCollectionScan := by
  cases hDoc : inp.hasDocIds <;>
    simp [decideLowering, QueryShape.effectiveFilter, hasPointDocId,
      hShape, hLive, hIdxSupport, hHasIdx, hDoc]

-- Promise: a live flat select with a non-indexed filter and a matching ordering index uses
-- an index scan rather than dropping to an unindexed collection scan.
theorem non_indexed_filter_with_ordering_index_never_collection_scans (inp : LoweringInput)
    (hShape : inp.shape = QueryShape.flat (some FilterShape.other))
    (hLive : inp.showDeleted = false)
    (hIdxSupport : inp.supportsIndexQueries = true)
    (hHasIdx : inp.hasIndexes = true)
    (hOrderIdx : inp.hasOrderingIndex = true) :
    decideLowering inp ≠ LoweringOutcome.loweredCollectionScan := by
  cases hDoc : inp.hasDocIds <;>
    simp [decideLowering, QueryShape.effectiveFilter, QueryShape.supportsOrderingIndex,
      hasPointDocId, hShape, hLive, hIdxSupport, hHasIdx, hOrderIdx, hDoc]

-- Raw stream implementations in `crates/database/db/src/read/sagax_raw.rs`.
inductive StreamKind where
  -- `RawCollectionStream` (ascending collection scan).
  | collection
  -- `RawIndexStream` (index entries joined with raw document bodies).
  | index

-- How a raw stream checks a visited document's deletion marker.
inductive MarkerStrategy where
  -- Ascending `DeletedCursor` keys-only iterator (`ScanCheck::Stretch`, read-only only).
  | deletedCursor
  -- Lazy `has_no_markers` prefix probe (read-only index scans only).
  | lazyNoMarkersProbe
  -- Per-document validated `collection.is_deleted` (`datastore.has`) point read.
  | perDocPointRead
  deriving DecidableEq

-- Strategy selector in `RawCollectionStream::open` and `RawIndexStream::open`.
-- The concurrent-delete commit-validation race that requires this gate is verified in
-- `proofs/tla/SagaxRawStreamIsolation.tla`.
def selectMarkerStrategy (kind : StreamKind) (readOnly : Bool) : MarkerStrategy :=
  if !readOnly then
    MarkerStrategy.perDocPointRead
  else
    match kind with
    | StreamKind.collection => MarkerStrategy.deletedCursor
    | StreamKind.index => MarkerStrategy.lazyNoMarkersProbe

-- Pure decision lemma: `selectMarkerStrategy` picks `perDocPointRead` for writable streams.
-- Commit-time conflict under concurrent soft-delete is verified by
-- `INV_WritableCollectionDeleteConflicts` and `INV_WritableIndexDeleteConflicts` in
-- `proofs/tla/SagaxRawStreamIsolation.tla`.
theorem writable_raw_stream_uses_per_doc_point_read (kind : StreamKind) :
    selectMarkerStrategy kind false = MarkerStrategy.perDocPointRead := by
  cases kind <;> rfl

-- Corollary for indexed raw streams specifically.
theorem writable_index_scan_never_elides_deleted_point_read :
    selectMarkerStrategy StreamKind.index false = MarkerStrategy.perDocPointRead :=
  writable_raw_stream_uses_per_doc_point_read StreamKind.index

-- Snapshot-time facts checked before opening a raw zero-copy stream for sagax.
-- Models crates/engine/query/src/sagax_bridge/mod.rs is_sagax_eligible_collection,
-- crates/database/db/src/read/sagax_raw.rs raw_stream_matches, and
-- crates/database/db/src/read/lensed/autocommit/migration.rs has_migrations_in_systemstore.
structure RawStreamCheck where
  -- Version ID the query was lowered against.
  expectedVersion : Nat
  -- Version ID actually loaded inside the stream's read snapshot.
  snapshotVersion : Nat
  -- Whether the snapshot's collection still holds the index the plan lowered against.
  indexInSnapshot : Bool
  -- Whether the snapshot collection carries an inline ACP policy.
  hasPolicy : Bool
  -- Whether the snapshot collection carries a synced policy CID binding.
  hasPolicyCid : Bool
  -- Whether the snapshot collection is a view.
  isView : Bool
  -- Whether the snapshot collection is a `@chunk` child collection.
  isChunk : Bool
  -- Whether the snapshot collection is embedded-only.
  isEmbeddedOnly : Bool
  -- Whether any version of the collection in the snapshot has a lens transform.
  hasMigrations : Bool

-- Whether the collection schema itself is eligible for raw sagax execution and P2P catalog registration.
def isCollectionEligible (c : RawStreamCheck) : Bool :=
  -- No inline policy, no bound policy CID, not a view, not a chunk collection, and not embedded-only.
  !c.hasPolicy && !c.hasPolicyCid && !c.isView && !c.isChunk && !c.isEmbeddedOnly

-- Whether a raw stream may be opened in the read snapshot: the version matches, the schema is
-- eligible, and no lens migration applies in that snapshot.
def admitRawStream (c : RawStreamCheck) : Bool :=
  -- Version match closes TOCTOU schema/policy swaps and pinned-version bypasses; eligibility and
  -- migration checks ensure ACP, views, chunks, and lenses are never skipped.
  (c.expectedVersion == c.snapshotVersion) && isCollectionEligible c && !c.hasMigrations

-- Promise: a raw stream is never opened when the snapshot's collection version differs from the
-- version the query was lowered against.
theorem raw_stream_rejects_version_mismatch (c : RawStreamCheck)
    (hDiff : c.expectedVersion ≠ c.snapshotVersion) :
    admitRawStream c = false := by
  -- Because the two version IDs differ, their boolean equality check evaluates to false.
  have hNeq : (c.expectedVersion == c.snapshotVersion) = false := beq_false_of_ne hDiff
  -- Substituting false into the leading conjunction short-circuits admission to false.
  simp [admitRawStream, hNeq]

-- Whether a raw index stream may be opened in the read snapshot: collection admission, plus the
-- index the plan lowered against still being in the snapshot. A dropped index keeps the version
-- ID, so only this check can tell the plan is stale.
def admitRawIndexStream (c : RawStreamCheck) : Bool :=
  -- The index must be there for the plan to read what it planned to read.
  admitRawStream c && c.indexInSnapshot

-- Promise: a raw index stream is never opened for an index the snapshot no longer holds, which is
-- what a plan lowered before the index was dropped names.
theorem raw_stream_rejects_dropped_index (c : RawStreamCheck)
    (hDropped : c.indexInSnapshot = false) :
    admitRawIndexStream c = false := by
  -- The trailing conjunct is false.
  simp [admitRawIndexStream, hDropped]

-- Promise: a raw stream is never opened for a collection with a policy, policy CID, view query,
-- chunk parent, embedded-only flag, or lens migration.
theorem raw_stream_rejects_protected_or_migrated (c : RawStreamCheck)
    (hBlocked : c.hasPolicy = true ∨ c.hasPolicyCid = true ∨ c.isView = true ∨
      c.isChunk = true ∨ c.isEmbeddedOnly = true ∨ c.hasMigrations = true) :
    admitRawStream c = false := by
  -- Inspect whichever blocking condition holds; each forces a negated conjunct to false.
  rcases hBlocked with h | h | h | h | h | h <;>
    simp [admitRawStream, isCollectionEligible, h]

-- Transaction context checked before a select may touch global sagax bindings or remembered queries.
-- Models crates/engine/query/src/runner/query/select.rs and
-- crates/engine/query/src/runner/turn.rs.
structure TxnSagaxGate where
  -- Whether the request runs inside an explicit transaction.
  inExplicitTxn : Bool
  -- Whether the transaction is read-only.
  isReadonly : Bool
  -- Whether the collection schema matches the database's committed schema.
  matchesCommittedSchema : Bool

-- Whether lowering through the shared sagax runtime is allowed without polluting global bindings.
def mayLowerInTxn (g : TxnSagaxGate) : Bool :=
  -- Read-only transactions see only committed schemas; writable ones must match committed state.
  g.isReadonly || g.matchesCommittedSchema

-- Whether a query may be stored in the global remembered-query cache.
def mayRememberInTxn (g : TxnSagaxGate) : Bool :=
  -- Only standalone read-only queries may populate the global remembered cache.
  !g.inExplicitTxn && g.isReadonly

-- Request facts the select decides the fused path on before lowering.
-- Models crates/engine/query/src/runner/query/select.rs QueryRunner::execute_select_attempt.
structure SelectGate where
  -- Whether the request selects a collection version rather than the active one.
  selectsVersion : Bool
  -- Whether the cached collection the plan would be lowered against is eligible.
  collectionEligible : Bool

-- Whether a select may answer on the fused path at all.
def mayUseFusedPath (g : SelectGate) : Bool :=
  -- A selected version may predate the policy its collection's active version binds, so the
  -- fused path, which makes no access decision, never serves one.
  !g.selectsVersion && g.collectionEligible

-- Promise: a request that selects a collection version never answers on the fused path.
theorem selected_version_never_uses_fused_path (g : SelectGate)
    (hSelected : g.selectsVersion = true) :
    mayUseFusedPath g = false := by
  -- Negating true gives false, and false short-circuits the conjunction.
  simp [mayUseFusedPath, hSelected]

-- Promise: an uncommitted schema change inside a writable transaction never lowers through the
-- global sagax runtime and never writes to the global remembered-query cache.
theorem uncommitted_schema_never_pollutes_sagax (g : TxnSagaxGate)
    (hWrite : g.isReadonly = false)
    (hUncommitted : g.matchesCommittedSchema = false) :
    mayLowerInTxn g = false ∧ mayRememberInTxn g = false := by
  -- Both predicates reduce directly to false when writable and uncommitted.
  simp [mayLowerInTxn, mayRememberInTxn, hWrite, hUncommitted]

-- Promise: an explicit transaction never writes to the global remembered-query cache.
theorem explicit_txn_never_remembers (g : TxnSagaxGate)
    (hExplicit : g.inExplicitTxn = true) :
    mayRememberInTxn g = false := by
  -- Negating true gives false immediately.
  simp [mayRememberInTxn, hExplicit]

-- Result produced by running a remembered query through sagax.
-- Models crates/engine/query/src/runner/remembered.rs run_remembered / answer_remembered.
inductive RememberedOutcome where
  -- The remembered plan produced a JSON answer.
  | answered
  -- The fetcher declined raw streaming (or an index owes a reindex), so Volcano should run.
  | declined
  -- The compiled engine itself failed: an error of its own at its start, on a page or on a resume.
  | engineFailed
  -- A storage error, a memory limit or the query deadline: the caller's to hear about.
  | failed

-- Action the runner takes after attempting a remembered query.
inductive RememberedAction where
  -- Return the answered JSON response immediately.
  | returnAnswer
  -- Fall back to the full parse/plan/Volcano path.
  | fallbackToVolcano
  -- Return the execution or timeout error immediately without re-running the query.
  | propagateError
  -- Drop the remembered query and answer on the full parse/plan/Volcano path.
  | forgetAndFallBack
  deriving DecidableEq

-- Decision mapping a remembered execution outcome to the runner's action.
def handleRemembered (o : RememberedOutcome) : RememberedAction :=
  match o with
  -- Answered: return the result directly.
  | RememberedOutcome.answered => RememberedAction.returnAnswer
  -- Declined: fall back to Volcano cleanly.
  | RememberedOutcome.declined => RememberedAction.fallbackToVolcano
  -- The compiled engine failed: forget the query and let Volcano answer.
  | RememberedOutcome.engineFailed => RememberedAction.forgetAndFallBack
  -- Failed (including timeout): propagate the error immediately.
  | RememberedOutcome.failed => RememberedAction.propagateError

-- Promise: an execution or timeout error from a remembered query is propagated immediately and
-- never triggers a second full query execution.
theorem remembered_error_never_falls_back :
    handleRemembered RememberedOutcome.failed = RememberedAction.propagateError ∧
    handleRemembered RememberedOutcome.failed ≠ RememberedAction.fallbackToVolcano := by
  -- Both conjuncts hold directly by definition unfolding and constructor distinctness.
  exact ⟨rfl, by decide⟩

-- Promise: a remembered query whose compiled engine failed is forgotten and answered by Volcano,
-- never returned to the caller as an error and never kept for the next request.
theorem remembered_engine_failure_forgets_and_falls_back :
    handleRemembered RememberedOutcome.engineFailed = RememberedAction.forgetAndFallBack := by
  -- The match arm for an engine failure is this action.
  rfl

-- The errors the compiled engine can raise: the variants of `sagax::SagaxError` the code
-- tells apart, and one for every other, including any a newer engine adds.
-- Models crates/engine/query/src/sagax_bridge/exec.rs failure_of.
inductive EngineError where
  -- The plan is malformed, ill-typed or unsupported.
  | invalidPlan | typeCheck | unsupported
  -- The plan and what was bound to it disagree.
  | paramMismatch | layout | columnBatch
  -- The engine broke while running or compiling.
  | execution | protocol | bytecodeVerify | jitRejected | jitLoad
  -- The engine's own files and caches failed.
  | spill | invalidCacheConfig | directoryLocked | cacheClosed | cacheIo | cacheCorrupt
  -- The memory the caller allowed the engine ran out.
  | memoryBudgetExceeded
  -- A variant the code does not name.
  | other
  deriving DecidableEq

-- Whether an error goes to the caller instead of starting the Volcano run.
def returnedToCaller : EngineError → Bool
  -- Running Volcano after a memory limit would use memory the limit refused.
  | EngineError.memoryBudgetExceeded => true
  -- Every other error is a defect in the compiled engine.
  | _ => false

-- Promise: the memory budget is the only compiled-engine error the caller sees.
theorem only_the_memory_budget_is_returned (e : EngineError) :
    returnedToCaller e = true ↔ e = EngineError.memoryBudgetExceeded := by
  -- There are finitely many errors: check each one.
  cases e <;> simp [returnedToCaller]

-- Whether a request may start the compiled engine, given whether one of its runs failed.
-- A request here is one attempt at a GraphQL request or at a statement of an atomic
-- operation: each starts with no failed run behind it.
-- Models crates/engine/query/src/runner/mod.rs compiled_queries.
def mayRunCompiled (failedBefore : Bool) : Bool :=
  -- One failure ends compiled runs for the request.
  !failedBefore

-- Promise: after a failed run that attempt never starts the compiled engine again.
theorem no_compiled_run_after_a_failure : mayRunCompiled true = false := by
  -- Negating true is false.
  rfl

-- The time the Volcano run gets after a compiled run used `spent` of the request's `limit`.
-- Models crates/engine/query/src/runner/executor.rs within_deadline_on.
def timeLeft (limit spent : Nat) : Nat :=
  -- What is left, and nothing once the limit is used up.
  limit - spent

-- Promise: the two runs together never get more than the one limit.
theorem two_runs_share_one_limit (limit spent : Nat) (within : spent ≤ limit) :
    spent + timeLeft limit spent ≤ limit := by
  -- Natural subtraction gives back what is left of a number at least as large.
  unfold timeLeft; omega

end SagaxBridgeLowering
