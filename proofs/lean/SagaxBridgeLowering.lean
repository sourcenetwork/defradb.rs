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

end SagaxBridgeLowering
