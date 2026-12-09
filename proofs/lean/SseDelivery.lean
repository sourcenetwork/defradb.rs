/-!
# SSE delivery after loss or a query error

A subscriber has a bounded queue. A full queue can drop an update. The HTTP
stream must then end so its client can fetch state again. A query error must
be sent as an error, even when the query has no rows. An empty successful query
is still filtered away. Before its first event the stream checks the request
once through the plain path (`open_failure`): an invalid request the plain path
refuses sends that error and completes, and a check that failed for a reason
that passes keeps the stream. A subscription its client tagged with an origin
skips, before any query, an update whose event carries the same tag: the
client's own write. This models the decision in `graphql` in
`crates/database/db/src/stream/delivery/graphql.rs` (with
`subscription_accepts_origin` in `crates/engine/query/src/subscription.rs`),
which `graphql_sse` in `crates/surfaces/http/src/handlers/graphql/query.rs`
runs, and the FFI subscription's per-update decision in
`crates/entry-points/ffi/src/query/exec.rs`; the open check's ordering is
`proofs/tla/SubscriptionOpenCheck.tla`, and the origin skip's race with the
write's response is `proofs/tla/SubscriptionOrigin.tla`.
-/
namespace SseDelivery

-- A scoped query can return rows, no rows, or an error.
inductive Result where
  | rows | empty | error
  deriving DecidableEq

-- The stream sends a result, skips it, or ends for recovery.
inductive Action where
  | sendRows | skip | sendError | recover
  deriving DecidableEq

-- A dropped update takes priority over the scoped query's answer.
def decide (dropped : Bool) (result : Result) : Action :=
  if dropped then .recover else
    match result with
    | .rows => .sendRows
    | .empty => .skip
    | .error => .sendError

-- A detected loss always asks the client to recover.
theorem loss_requires_recovery (result : Result) : decide true result = .recover := by
  rfl

-- An overflow closes only a subscription that opted into terminal loss.
def closeAfterOverflow (closeOnOverflow : Bool) : Bool := closeOnOverflow

-- A loss-aware stream closes even if its queue has already been drained.
theorem loss_aware_closes : closeAfterOverflow true = true := by
  rfl

-- Ordinary raw subscribers keep their existing lossy queue behavior.
theorem raw_stays_open : closeAfterOverflow false = false := by
  rfl

-- A failed query is never mistaken for a successful empty result.
theorem errors_are_forwarded : decide false .error = .sendError := by
  rfl

-- A successful empty result remains invisible.
theorem empty_is_skipped : decide false .empty = .skip := by
  rfl

-- A typed authorization refusal is different from a successful empty read.
inductive QueryFailure where
  | permissionDenied | other
  deriving DecidableEq

-- The wire code comes from the failure's type, never from its message.
def code (failure : QueryFailure) : Option String :=
  match failure with
  | .permissionDenied => some "PERMISSION_DENIED"
  | .other => none

-- A client can identify an explicit authorization refusal.
theorem denial_has_code : code .permissionDenied = some "PERMISSION_DENIED" := by
  rfl

-- An unrelated query failure does not assert a refusal.
theorem other_has_no_denial : code .other = none := by
  rfl

-- Once subscribed, the stream runs the request once as a plain request,
-- raced with the server closing. A good request answers that it needs a
-- stream; an invalid one (an unknown filter field) answers with its error; a
-- check can also fail for a reason that passes (a store read failed, a
-- provider answered late), which says nothing about the request.
inductive OpenCheck where
  | needsStream | invalid | transient | closing
  deriving DecidableEq

-- What the stream does after that check.
inductive OpenOutcome where
  | stream | errorThenComplete | complete
  deriving DecidableEq

-- The decision `open_failure` makes in `graphql`.
def openOutcome : OpenCheck → OpenOutcome
  -- A good request streams its updates.
  | .needsStream => .stream
  -- An invalid one sends its error as the first result, then completes.
  | .invalid => .errorThenComplete
  -- A failure that passes keeps the stream, unlike Go's, which ends it.
  | .transient => .stream
  -- A closing server completes the stream without waiting for the check.
  | .closing => .complete

-- An invalid request is told why, and its stream ends.
theorem bad_open_reports_then_completes : openOutcome .invalid = .errorThenComplete := by
  rfl

-- A check that failed for a reason that passes keeps the stream.
theorem transient_open_keeps_stream : openOutcome .transient = .stream := by
  rfl

-- Closing ends the stream even while its check runs.
theorem closing_open_completes : openOutcome .closing = .complete := by
  rfl

-- Only an invalid request ends its stream with an error at open.
theorem only_invalid_open_is_refused (check : OpenCheck) :
    openOutcome check = .errorThenComplete ↔ check = .invalid := by
  -- One case per check answer.
  cases check <;> simp [openOutcome]

-- A kept subscription runs the request again for each update. That run can
-- return rows, no rows, an error saying the request itself is invalid (a bad
-- filter kept past a check that failed for a reason that passes), or an
-- error that may pass.
inductive UpdateRun where
  | rows | empty | invalid | transient
  deriving DecidableEq

-- The FFI subscription sends the run, skips it, or sends it and ends.
inductive UpdateAction where
  | send | skip | sendThenEnd
  deriving DecidableEq

-- The decision `subscribe` in `crates/entry-points/ffi/src/query/exec.rs`
-- makes for each update, with `update_refused` naming an invalid request.
def ffiUpdate : UpdateRun → UpdateAction
  -- Rows are a result for the client.
  | .rows => .send
  -- No rows: the filter excluded the document, so there is nothing to send.
  | .empty => .skip
  -- An invalid request is told why, and the subscription ends.
  | .invalid => .sendThenEnd
  -- An error that may pass carries no rows, so it is skipped and the
  -- subscription stays for the next update.
  | .transient => .skip

-- A bad request found by an update reaches the client as its last result.
theorem ffi_invalid_update_reports_then_ends : ffiUpdate .invalid = .sendThenEnd := by
  rfl

-- Only an invalid request ends the FFI subscription on an update.
theorem ffi_only_invalid_update_ends (run : UpdateRun) :
    ffiUpdate run = .sendThenEnd ↔ run = .invalid := by
  -- One case per run answer.
  cases run <;> simp [ffiUpdate]

-- A subscription may carry its client's origin tag, and an update's event
-- the tag of the request that made it; either may have none. The update
-- reaches the subscription unless both carry the same tag.
-- This is `subscription_accepts_origin`.
def acceptsOrigin : Option String → Option String → Bool
  -- A subscription without a tag skips nothing.
  | none, _ => true
  -- An update without a tag (merged from a peer, or untagged) reaches all.
  | some _, none => true
  -- Two tags: the update is skipped only when they are the same.
  | some subscriber, some event => !(subscriber == event)

-- A subscription skips exactly the updates its own tag made: an update is
-- refused if and only if both carry one tag.
theorem origin_skips_only_own (subscriber event : Option String) :
    acceptsOrigin subscriber event = false ↔ ∃ tag, subscriber = some tag ∧ event = some tag := by
  -- One case per side having a tag or not; with two tags what is left is
  -- that the two tags are equal, read either way round.
  cases subscriber <;> cases event <;> simp [acceptsOrigin]
  exact eq_comm

-- A subscription without a tag receives every update, as before the tag.
theorem untagged_subscription_skips_nothing (event : Option String) :
    acceptsOrigin none event = true := by
  rfl

-- An update no tagged request made reaches every subscription.
theorem untagged_update_reaches_all (subscriber : Option String) :
    acceptsOrigin subscriber none = true := by
  -- Either the subscription has no tag or the update has none.
  cases subscriber <;> rfl

-- What the stream does with one update: a detected loss first, then the
-- origin skip, and only then the scoped query, whose result `decide` reads.
def onUpdate (dropped : Bool) (subscriber event : Option String) (result : Result) : Action :=
  if dropped then .recover
  else if acceptsOrigin subscriber event then decide false result
  else .skip

-- The client's own update is skipped whatever its query would have answered,
-- an error included: the stream never sends it and never ends for it.
theorem own_update_skipped (tag : String) (result : Result) :
    onUpdate false (some tag) (some tag) result = .skip := by
  simp [onUpdate, acceptsOrigin]

-- The origin skip never hides a loss: a dropped update still ends the stream.
theorem origin_never_hides_loss (subscriber event : Option String) (result : Result) :
    onUpdate true subscriber event result = .recover := by
  rfl

-- Any other update is answered exactly as without the tag.
theorem others_unchanged (subscriber event : Option String) (result : Result)
    (h : acceptsOrigin subscriber event = true) :
    onUpdate false subscriber event result = decide false result := by
  simp [onUpdate, h]

/-! ## Skipping another collection's update

A subscription whose root field is a plain collection selection resolves that
collection's stable ID when the stream opens. An update whose collection is
another one is skipped before its query runs. The update's collection is read
through `observation_collection_id`, the stable ID, so a chunk rebuild or a
merge of the subscribed collection — which carry a version ID in
`collection_id` — are still queried. This models
`subscription_accepts_collection` in
`crates/engine/query/src/subscription.rs`, called from `graphql` in
`crates/database/db/src/stream/delivery/graphql.rs` (which `graphql_sse`
runs) and the FFI `subscribe`. A view, a shape naming no collection and a
stream whose collection did not resolve at open have no filter (`none`). Go
filters the same way for a plain `Select` (`internal/db/subscriptions.go`,
#4909). -/

-- What a stream does with an update: run its query, or skip it.
inductive CollectionAction where
  | query | skip
  deriving DecidableEq

-- A subscription's collection filter: no filter (`none`) skips nothing, a
-- filter (`some id`) keeps only the updates whose stable collection is `id`.
def acceptsCollection : Option String → String → Bool
  | none, _ => true
  | some subscribed, event => subscribed == event

-- The decision the loop makes for one update.
def onCollection (subscribed : Option String) (event : String) : CollectionAction :=
  if acceptsCollection subscribed event then .query else .skip

-- A stream with no filter runs the query for every update, as before.
theorem no_name_skips_nothing (event : String) :
    onCollection none event = .query := by
  rfl

-- An update of the subscribed collection always runs its query, whether its
-- collection is a stable ID or a version ID: the filter compares whatever the
-- event field holds, and it holds the subscribed ID in that case.
theorem same_collection_queried (id : String) :
    onCollection (some id) id = .query := by
  simp [onCollection, acceptsCollection]

-- A version ID never matches the subscription's stable ID. So a loop that
-- compared `collection_id` would skip a chunk rebuild or a merge of the
-- subscribed collection, whose `collection_id` holds a version ID; the
-- comparison has to read `observation_collection_id`.
theorem version_id_would_be_skipped (stable version : String) (h : version ≠ stable) :
    onCollection (some stable) version = .skip := by
  simp [onCollection, acceptsCollection, Ne.symm h]

-- Exactly the other collection's update is skipped.
theorem collection_skip_only_other (subscribed event : String)
    (h : event ≠ subscribed) :
    onCollection (some subscribed) event = .skip := by
  simp [onCollection, acceptsCollection, Ne.symm h]

end SseDelivery
