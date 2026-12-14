---- MODULE OwedDrainRetry ----
\* The story, in plain words.
\*
\* A backup device cannot submit changes to Vera, so documents created on it
\* owe their registration ("reg") and relationship changes staged on it owe
\* their change ("chg") in the local ACP outbox. When the device takes over the
\* active role, the node runs one drain pass right away to settle everything it
\* owes. That first pass can fail for a passing reason, for example because the
\* newly active Vera node is not yet proposing in its new term.
\*
\* Who acts:
\*   * the host takes over the active role, moving the device from backup to
\*     active and starting the immediate takeover drain pass;
\*   * the Vera node starts proposing after the takeover and may suffer a
\*     bounded number of passing failures, including an ambiguous success where
\*     Vera applied an item but the response was lost or local cleanup failed
\*     before the outbox record was cleared;
\*   * a re-entrant voided-term callback (OweAgain::settle_owed) that fires
\*     while a pass holds the settling lock never blocks on the lock. It stages
\*     a registration ("late") at a key the running pass's cursor has already
\*     passed, so that pass cannot see it, and sets the retry-and-reset wake
\*     bits so the drainer runs a follow-up pass that does;
\*   * the background drainer reads and clears the unified wake bitmask
\*     atomically, sleeps with bounded exponential backoff (doubling up to
\*     MaxBackoff) while retryable work remains, acquires the single pass lock,
\*     submits owed registrations first and owed relationship changes second
\*     (split into BeginSubmit and CompleteSubmit steps);
\*   * a reader (Node::owed_acp_count -> owed_count) counts the owed items in
\*     two scans, registrations then changes, while passes keep changing the
\*     outbox (CountBegin / CountFinish). Both scans read one read-only
\*     snapshot transaction.
\*
\* Each owed item is either "good" (Vera will accept it once proposing) or a
\* "final_refusal" (Vera refuses it for good, e.g. CreateNotAuthorized or
\* PermissionDenied). A final refusal is parked and must never be retried
\* automatically, and a staged change behind a parked registration counts as
\* parked rather than retryable. The late registration is always good and is
\* outside the visible counts the passes report.
\*
\* Explicit assumption (matching AcpOutbox.tla):
\*   AssumeReceiptRetrievable  after a relationship change ("chg") landed on
\*       Vera and its answer was lost, its receipt, journal entry, or provider
\*       outcome note remains retrievable so a retry resolves it without
\*       resubmitting. When FALSE (RequestOutcome::Unknown -> Step::Retry in
\*       crates/engine/acp/src/external/drain.rs), the retry cannot tell
\*       "landed" from "lost", submits again, and INV_AtMostOnce is violated
\*       (MC_OwedDrainRetry_Red_AmbiguousDoubleApply). Registrations ("reg")
\*       always check is_doc_registered before submitting and reconcile without
\*       resubmitting even if local cleanup fails after acceptance.
\*
\* What must never happen:
\*   1. Nothing owed is silently dropped on a transient failure or marked
\*      settled without Vera holding it - INV_NothingDropped.
\*   2. Nothing owed is applied twice on Vera (under AssumeReceiptRetrievable)
\*      - INV_AtMostOnce.
\*   3. A refusal that is final is never retried automatically
\*      - INV_FinalStaysFinal.
\*   4. The retry backoff never grows past MaxBackoff - INV_BackoffBounded.
\*   5. When no pass is running, the visible counts of retryable and parked
\*      owed items match the durable outbox exactly - INV_VisibleCountAccurate.
\*   6. A relationship change never settles before its document's registration
\*      is held by Vera - INV_RegBeforeChange.
\*   7. A finished count is the count of the one outbox state its read began
\*      on, never registrations from one state and changes from a later one
\*      (MC_OwedDrainRetry_Red_MixedSnapshotCount) - INV_CountFromOneSnapshot.
\*
\* What must happen:
\*   8. Once the device takes over and proposes, every retryable owed item
\*      eventually settles without a restart, including the late registration
\*      only the re-entrant wake reaches (MC_OwedDrainRetry_Red_NoReentrantWake),
\*      every final refusal stays refused, and the visible retryable count
\*      reaches zero - LIVE_RetryableSettles.
\*
\* Code this models:
\*   crates/engine/acp/src/external/drainer.rs            drain_owed_changes, Backoff, DrainerWake
\*   crates/engine/acp/src/external/drain.rs              send_request
\*   crates/engine/acp/src/external.rs                    ExternalDocumentAcp::redrive_staged_registrations,
\*                                                        ExternalDocumentAcp::schedule_owed_retry, RedriveReport
\*   crates/engine/acp/src/external/voided.rs             OweAgain::settle_owed
\*   crates/engine/acp/src/external/registration.rs       settle_with, note_failure, is_registration_retryable
\*   crates/engine/acp/src/external/owed.rs               ExternalDocumentAcp::owed_count, owed_count_in
\*   crates/entry-points/defra-node/src/embedded_vera_switch.rs
\*                                                        Node::take_over_embedded_vera,
\*                                                        Node::complete_embedded_vera_switch
\*   crates/entry-points/defra-node/src/node_core/owed.rs NodeCore::send_all_owed_acp
\*   crates/entry-points/defra-node/src/lib.rs            Node::owed_acp_count

EXTENDS Naturals, FiniteSets \* numbers and finite sets

CONSTANTS \* model parameters, assumption switches, and bug-injection switches
  MaxBackoff,               \* cap on retry backoff steps (models MAX_BACKOFF = 60s)
  MaxTransient,             \* bound on passing failures / ambiguous outcomes after proposing
  RetryRegistrations,       \* TRUE: drainer retries owed registrations as well as changes
  WakeOnTakeover,           \* TRUE: failed takeover pass schedules a drainer retry wake
  CapBackoff,               \* TRUE: backoff doubling is capped at MaxBackoff
  FinalStaysFinal,          \* TRUE: refused items are skipped by automatic retries
  SerializePasses,          \* TRUE: takeover pass and drainer share the settling lock
  PreserveOnTransient,      \* TRUE: transient failures keep items staged, never dropped
  CountMatchesStore,        \* TRUE: visible count includes both registrations and changes
  AssumeReceiptRetrievable, \* TRUE: receipt/outcome note resolves applied-but-unknown changes
  CountOneSnapshot,         \* TRUE: owed_count scans registrations and changes in one snapshot
  ReentrantWakes            \* TRUE: a re-entrant settle_owed that finds the lock held wakes the drainer

ASSUME MaxBackoff \in Nat /\ MaxBackoff >= 1   \* backoff cap is at least one step
ASSUME MaxTransient \in Nat                    \* transient failure count is a number
ASSUME RetryRegistrations \in BOOLEAN          \* switch is a boolean
ASSUME WakeOnTakeover \in BOOLEAN              \* switch is a boolean
ASSUME CapBackoff \in BOOLEAN                  \* switch is a boolean
ASSUME FinalStaysFinal \in BOOLEAN             \* switch is a boolean
ASSUME SerializePasses \in BOOLEAN             \* switch is a boolean
ASSUME PreserveOnTransient \in BOOLEAN         \* switch is a boolean
ASSUME CountMatchesStore \in BOOLEAN           \* switch is a boolean
ASSUME AssumeReceiptRetrievable \in BOOLEAN    \* assumption switch is a boolean
ASSUME CountOneSnapshot \in BOOLEAN            \* switch is a boolean
ASSUME ReentrantWakes \in BOOLEAN              \* switch is a boolean

Items == {"reg", "chg"} \* one owed registration and one owed relationship change
WakeBits == {"now", "retry", "reset"} \* unified atomic wake bitmask bits
States == {"staged", "settled", "refused", "dropped"} \* outbox states of one item

\* Minimum of two numbers, used to cap exponential backoff.
Min(a, b) == IF a <= b THEN a ELSE b \* returns the smaller of a and b

VARIABLES \* all state tracked by the model
  role,             \* "backup" before takeover, "active" after takeover
  proposing,        \* TRUE once the active Vera node is proposing blocks
  transientLeft,    \* how many passing failures or ambiguous outcomes remain
  kind,             \* per item: "good" (will succeed) or "final_refusal" (permanent no)
  itemState,        \* per item: "staged", "settled", "refused", or "dropped"
  providerHolds,    \* per item: TRUE once Vera has applied the item
  effects,          \* per item: how many times Vera applied the item (must stay <= 1)
  takeoverPass,     \* "none" before takeover, "running" during Pass 1, "done" after
  takeoverInFlight, \* item currently sent to Vera by Pass 1, or "none"
  drainer,          \* "idle" waiting for wake, "sleeping" on backoff, "running" in a pass
  drainerInFlight,  \* item currently sent to Vera by the drainer, or "none"
  backoff,          \* current backoff delay (0 when idle, else positive)
  wakeFlags,        \* unified atomic wake bitmask: subset of {"now", "retry", "reset"}
  reentrantFired,   \* TRUE once the re-entrant OweAgain::settle_owed hook has fired
  visibleRetryable, \* visible count of items still retryable
  visibleParked,    \* visible count of items parked (refused or held behind refused reg)
  retriedFinal,     \* TRUE if any automatic retry ever resubmitted a refused item
  lateReg,          \* the registration the re-entrant callback staged: "none", "staged", "settled"
  lateVisible,      \* TRUE when the running drainer pass began after lateReg was staged
  reader,           \* owed_count reader: "idle" or "reading" between its two scans
  readSnap,         \* the outbox state the reader's registration scan read
  readCount         \* the last finished count: [retryable, parked]

lateVars == <<lateReg, lateVisible>> \* the late registration's state
countVars == <<reader, readSnap, readCount>> \* the owed_count reader's state

vars == <<role, proposing, transientLeft, kind, itemState, providerHolds, \* state tuple part 1
          effects, takeoverPass, takeoverInFlight, drainer, drainerInFlight, \* state tuple part 2
          backoff, wakeFlags, reentrantFired, visibleRetryable, visibleParked, \* state tuple part 3
          retriedFinal, lateVars, countVars>> \* every state variable in one tuple

\* Whether item i in store state st is retryable (matches OwedCount / OwedEntry::sendable):
\* a staged change held behind a refused registration counts as parked, not retryable.
ItemRetryable(st, i) == \* true iff automatic retries can still submit item i
  /\ st[i] = "staged" \* item must be staged
  /\ (i = "chg" => st["reg"] /= "refused") \* change behind refused reg is parked

\* Whether item i in store state st is parked (refused, or staged behind a refused reg).
ItemParked(st, i) == \* true iff item i is parked and needs operator/caller action
  \/ st[i] = "refused" \* directly refused by provider
  \/ (i = "chg" /\ st[i] = "staged" /\ st["reg"] = "refused") \* held behind refused reg

\* How many items are currently retryable in the durable store.
StoredRetryable(st) == Cardinality({i \in Items : ItemRetryable(st, i)}) \* exact retryable count

\* How many items are currently parked in the durable store.
StoredParked(st) == Cardinality({i \in Items : ItemParked(st, i)}) \* exact parked count

\* The count of one outbox state.
CountOf(st) == [retryable |-> StoredRetryable(st), parked |-> StoredParked(st)] \* one snapshot's count

\* What the visible retryable count reports after a pass: exact single-snapshot
\* count, or missing registrations when CountMatchesStore is FALSE.
ReportRetryable(st) == \* visible retryable count computed at end of a pass
  IF CountMatchesStore \* true in fixed code
  THEN StoredRetryable(st) \* counts both registrations and changes in one snapshot
  ELSE Cardinality({i \in Items \ {"reg"} : ItemRetryable(st, i)}) \* bug: omits registrations

\* What the visible parked count reports after a pass: exact single-snapshot
\* count, or missing registrations when CountMatchesStore is FALSE.
ReportParked(st) == \* visible parked count computed at end of a pass
  IF CountMatchesStore \* true in fixed code
  THEN StoredParked(st) \* counts both registrations and changes in one snapshot
  ELSE Cardinality({i \in Items \ {"reg"} : ItemParked(st, i)}) \* bug: omits registrations

\* Whether a retry pass can verify item i already landed on Vera without
\* submitting it again (is_doc_registered for "reg"; receipt/note for "chg").
CanReconcileHeld(i) == \* true when already-held item i settles without resubmitting
  providerHolds[i] /\ (i = "reg" \/ AssumeReceiptRetrievable) \* reg always checks; chg needs receipt

\* Every variable stays inside its expected value domain.
TypeOK == \* type invariant for every state variable
  /\ role \in {"backup", "active"} \* known device role
  /\ proposing \in BOOLEAN \* proposing flag
  /\ transientLeft \in 0..MaxTransient \* remaining passing faults / ambiguous outcomes
  /\ kind \in [Items -> {"good", "final_refusal"}] \* each item's true fate
  /\ itemState \in [Items -> States] \* outbox state
  /\ providerHolds \in [Items -> BOOLEAN] \* Vera chain state
  /\ effects \in [Items -> 0..2] \* applied count per item
  /\ takeoverPass \in {"none", "running", "done"} \* Pass 1 lifecycle
  /\ takeoverInFlight \in Items \cup {"none"} \* Pass 1 in-flight item
  /\ drainer \in {"idle", "sleeping", "running"} \* drainer task state
  /\ drainerInFlight \in Items \cup {"none"} \* drainer in-flight item
  /\ backoff \in Nat \* backoff delay value
  /\ wakeFlags \subseteq WakeBits \* unified wake bitmask
  /\ reentrantFired \in BOOLEAN \* re-entrant callback fired flag
  /\ visibleRetryable \in 0..Cardinality(Items) \* visible retryable count
  /\ visibleParked \in 0..Cardinality(Items) \* visible parked count
  /\ retriedFinal \in BOOLEAN \* final-retry violation flag
  /\ lateReg \in {"none", "staged", "settled"} \* late registration state
  /\ lateVisible \in BOOLEAN \* running pass sees the late registration
  /\ reader \in {"idle", "reading"} \* reader state
  /\ readSnap \in [Items -> States] \* the state the reader's first scan read
  /\ readCount \in [retryable : 0..Cardinality(Items), parked : 0..Cardinality(Items)] \* last count

\* Initially the device is a backup with one owed registration and one owed
\* relationship change, both staged, and the visible counts accurately reflect
\* the initial store (so CountMatchesStore = FALSE only fails after a real pass).
Init == \* initial state before takeover
  /\ role = "backup" \* starts as backup
  /\ proposing = FALSE \* not proposing yet
  /\ transientLeft = MaxTransient \* passing faults available
  /\ kind \in [Items -> {"good", "final_refusal"}] \* any mix of good and final refusal
  /\ itemState = [i \in Items |-> "staged"] \* both items start owed
  /\ providerHolds = [i \in Items |-> FALSE] \* Vera holds neither yet
  /\ effects = [i \in Items |-> 0] \* nothing applied yet
  /\ takeoverPass = "none" \* no takeover yet
  /\ takeoverInFlight = "none" \* nothing in flight on Pass 1
  /\ drainer = "idle" \* drainer is idle waiting for wake
  /\ drainerInFlight = "none" \* nothing in flight on drainer
  /\ backoff = 0 \* no active backoff
  /\ wakeFlags \in {{}, {"now"}} \* idle or a prior commit wake queued
  /\ reentrantFired = FALSE \* re-entrant settle_owed has not fired
  /\ visibleRetryable = StoredRetryable([i \in Items |-> "staged"]) \* exact initial count
  /\ visibleParked = 0 \* nothing parked initially
  /\ retriedFinal = FALSE \* no final refusal retried
  /\ lateReg = "none" \* the callback has staged nothing yet
  /\ lateVisible = FALSE \* no pass sees it
  /\ reader = "idle" \* no count in progress
  /\ readSnap = [i \in Items |-> "staged"] \* the reader last read the initial state
  /\ readCount = CountOf([i \in Items |-> "staged"]) \* and counted it

\* Whether item i is eligible to be started by a pass right now.
\* A relationship change waits until its document's registration is settled.
CanSubmit(i, isDrainer) == \* eligibility guard for item i
  /\ (i = "chg" => itemState["reg"] = "settled") \* registration settles before change
  /\ IF itemState[i] = "staged" \* staged item path
     THEN (~isDrainer \/ i = "chg" \/ RetryRegistrations) \* drainer skips reg when buggy
     ELSE (itemState[i] = "refused" /\ ~FinalStaysFinal) \* bug: retries final refusals

\* Whether any staged item still needs a retry pass from the drainer.
NeedsRetry(st) == \* true when drainer should sleep on backoff and retry
  \/ (st["reg"] = "staged" /\ RetryRegistrations) \* staged registration to retry
  \/ (st["chg"] = "staged" /\ st["reg"] = "settled") \* staged change ready to retry

\* Whether the running pass saw the late registration and left it owed: its
\* report then asks for another pass (RedriveReport::wants_another_pass).
LateNeedsRetry == lateVisible /\ lateReg = "staged" \* seen and still owed

\* Whether a drainer pass starting now sees the late registration: its
\* cursor starts again from the first key.
StartsSeeingLate == lateReg = "staged" \* staged before this pass began

\* Next backoff duration after a pass that still has retryable work.
NextBackoff(b) == \* exponential backoff doubling rule
  IF b = 0 THEN 1 \* first retry waits 1 unit
  ELSE IF CapBackoff THEN Min(b * 2, MaxBackoff) \* doubles up to MaxBackoff
  ELSE b * 2 \* bug: grows without bound

\* The backup device takes over the active role and immediately begins Pass 1
\* (Node::take_over_embedded_vera -> send_all_owed_acp). If SerializePasses is
\* TRUE, it waits until the drainer is not holding the settling lock.
TakeOver == \* backup transitions to active and starts Pass 1
  /\ role = "backup" \* only from backup role
  /\ takeoverPass = "none" \* takeover happens once
  /\ (SerializePasses => drainer /= "running") \* respects settling lock
  /\ role' = "active" \* device is now active
  /\ takeoverPass' = "running" \* starts immediate Pass 1
  /\ UNCHANGED <<proposing, transientLeft, kind, itemState, providerHolds, \* unchanged part 1
                 effects, takeoverInFlight, drainer, drainerInFlight, backoff, \* unchanged part 2
                 wakeFlags, reentrantFired, visibleRetryable, visibleParked, \* unchanged part 3
                 retriedFinal, lateVars, countVars>> \* rest unchanged

\* After takeover, the active Vera node finishes startup and begins proposing.
BecomeProposing == \* active Vera node begins proposing blocks
  /\ role = "active" \* only active node proposes
  /\ ~proposing \* not proposing yet
  /\ proposing' = TRUE \* now proposing blocks
  /\ UNCHANGED <<role, transientLeft, kind, itemState, providerHolds, \* unchanged part 1
                 effects, takeoverPass, takeoverInFlight, drainer, \* unchanged part 2
                 drainerInFlight, backoff, wakeFlags, reentrantFired, \* unchanged part 3
                 visibleRetryable, visibleParked, retriedFinal, lateVars, countVars>> \* rest unchanged

\* A re-entrant OweAgain::settle_owed call arrives while a pass already holds
\* the settling lock, staging a registration behind the running pass's cursor
\* (the callback in external/voided_tests.rs). Rather than blocking on the
\* mutex, it sets retry+reset in the unified wake bitmask and returns
\* immediately; with ReentrantWakes = FALSE it returns without waking.
ReentrantSettleOwed == \* non-blocking re-entrant settle_owed during an active pass
  /\ ~reentrantFired \* fires at most once
  /\ (takeoverPass = "running" \/ drainer = "running") \* settling lock is held
  /\ reentrantFired' = TRUE \* record that re-entrant hook fired
  /\ lateReg' = "staged" \* owes a registration the running pass cannot see
  /\ lateVisible' = FALSE \* the running pass's cursor is past its key
  /\ wakeFlags' = IF ReentrantWakes \* fixed code schedules a follow-up pass
                  THEN wakeFlags \cup {"retry", "reset"} \* schedules retry and resets backoff
                  ELSE wakeFlags \* bug: the callback returns without waking the drainer
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverPass, takeoverInFlight, \* unchanged part 2
                 drainer, drainerInFlight, backoff, visibleRetryable, \* unchanged part 3
                 visibleParked, retriedFinal, countVars>> \* rest unchanged

\* Pass 1 (send_all_owed_acp) reads a staged item: if Vera already holds it and
\* the pass can verify that (is_doc_registered or receipt/note), it reconciles
\* locally without sending; otherwise it sends the item to Vera.
TakeoverBeginSubmit(i) == \* Pass 1 reconciles or starts submitting item i
  /\ takeoverPass = "running" \* Pass 1 is running
  /\ takeoverInFlight = "none" \* no item currently in flight on Pass 1
  /\ CanSubmit(i, FALSE) \* item is eligible
  /\ itemState[i] = "staged" \* Pass 1 submits staged items
  /\ IF CanReconcileHeld(i) \* already held on Vera and verifiable
     THEN /\ itemState' = [itemState EXCEPT ![i] = "settled"] \* clears local record only
          /\ UNCHANGED takeoverInFlight \* no RPC sent to Vera
     ELSE /\ takeoverInFlight' = i \* item i is now in flight to Vera
          /\ UNCHANGED itemState \* stays staged until answer arrives
  /\ UNCHANGED <<role, proposing, transientLeft, kind, providerHolds, \* unchanged part 1
                 effects, takeoverPass, drainer, drainerInFlight, backoff, \* unchanged part 2
                 wakeFlags, reentrantFired, visibleRetryable, visibleParked, \* unchanged part 3
                 retriedFinal, lateVars, countVars>> \* rest unchanged

\* Pass 1 receives Vera's definitive answer for its in-flight item while proposing.
TakeoverCompleteSubmit(i) == \* Pass 1 finishes submitting item i
  /\ takeoverPass = "running" \* Pass 1 is running
  /\ takeoverInFlight = i \* item i is the one in flight
  /\ proposing \* Vera is proposing
  /\ takeoverInFlight' = "none" \* in-flight slot clears
  /\ IF kind[i] = "good" \* Vera accepts the item
     THEN /\ itemState' = [itemState EXCEPT ![i] = "settled"] \* record cleared once held
          /\ providerHolds' = [providerHolds EXCEPT ![i] = TRUE] \* Vera now holds item
          /\ effects' = [effects EXCEPT ![i] = IF @ < 2 THEN @ + 1 ELSE 2] \* applied once more
     ELSE /\ itemState' = [itemState EXCEPT ![i] = "refused"] \* final refusal parked
          /\ UNCHANGED <<providerHolds, effects>> \* Vera applied nothing
  /\ UNCHANGED <<role, proposing, transientLeft, kind, takeoverPass, \* unchanged part 1
                 drainer, drainerInFlight, backoff, wakeFlags, \* unchanged part 2
                 reentrantFired, visibleRetryable, visibleParked, \* unchanged part 3
                 retriedFinal, lateVars, countVars>> \* counts refresh at pass end

\* Pass 1 sends a good item and Vera applies it, but the answer is lost or
\* local cleanup fails with a storage error before the outbox record is cleared.
\* The record stays staged (never parked as refused), and Pass 1 schedules retry.
TakeoverAmbiguousSuccess(i) == \* Vera applied item i, but Pass 1 could not clear local record
  /\ takeoverPass = "running" \* Pass 1 is running
  /\ takeoverInFlight = i \* item i is the one in flight
  /\ proposing \* Vera is proposing
  /\ kind[i] = "good" \* Vera accepts and applies item i
  /\ ~providerHolds[i] \* first application on Vera
  /\ transientLeft > 0 \* bounded fault budget remains
  /\ takeoverInFlight' = "none" \* in-flight slot clears
  /\ providerHolds' = [providerHolds EXCEPT ![i] = TRUE] \* Vera holds the applied item
  /\ effects' = [effects EXCEPT ![i] = IF @ < 2 THEN @ + 1 ELSE 2] \* applied once on Vera
  /\ transientLeft' = transientLeft - 1 \* consumes one transient fault
  /\ takeoverPass' = "done" \* Pass 1 ends on ambiguous / cleanup error
  /\ wakeFlags' = IF WakeOnTakeover \* schedule retry wake when guarded
                  THEN wakeFlags \cup {"retry", "reset"} \* retry with backoff reset
                  ELSE wakeFlags \* bug: forgets to wake drainer
  /\ visibleRetryable' = ReportRetryable(itemState) \* item still staged in outbox
  /\ visibleParked' = ReportParked(itemState) \* never parked as refused
  /\ UNCHANGED <<role, proposing, kind, itemState, drainer, \* unchanged part 1
                 drainerInFlight, backoff, reentrantFired, retriedFinal, \* unchanged part 2
                 lateVars, countVars>> \* rest unchanged

\* Pass 1 hits a passing failure on its in-flight item (Vera not yet proposing
\* or a transient fault). The item stays staged (unless buggy PreserveOnTransient
\* drops it), Pass 1 stops early, updates visible counts, and schedules a retry
\* wake with backoff reset (unless buggy WakeOnTakeover forgets to wake).
TakeoverTransientFail(i) == \* Pass 1 fails transiently on item i
  /\ takeoverPass = "running" \* Pass 1 is running
  /\ takeoverInFlight = i \* item i is the one in flight
  /\ (~proposing \/ transientLeft > 0) \* passing failure occurs
  /\ LET nextState == \* outbox state after the transient fault
           IF PreserveOnTransient \* true in fixed code
           THEN itemState \* keeps everything owed
           ELSE [itemState EXCEPT ![i] = "dropped"] \* bug: drops owed item
     IN \* apply state transition with nextState
       /\ itemState' = nextState \* store updated or unchanged
       /\ takeoverInFlight' = "none" \* in-flight slot clears
       /\ transientLeft' = IF proposing /\ transientLeft > 0 \* decrement if proposing
                           THEN transientLeft - 1 \* consumes one transient fault
                           ELSE transientLeft \* not proposing yet
       /\ takeoverPass' = "done" \* Pass 1 ends early
       /\ wakeFlags' = IF WakeOnTakeover \* schedule retry wake when guarded
                       THEN wakeFlags \cup {"retry", "reset"} \* retry with backoff reset
                       ELSE wakeFlags \* bug: forgets to wake drainer
       /\ visibleRetryable' = ReportRetryable(nextState) \* refreshes visible retryable
       /\ visibleParked' = ReportParked(nextState) \* refreshes visible parked
  /\ UNCHANGED <<role, proposing, kind, providerHolds, effects, \* unchanged part 1
                 drainer, drainerInFlight, backoff, reentrantFired, \* unchanged part 2
                 retriedFinal, lateVars, countVars>> \* rest unchanged

\* Pass 1 finishes normally once no eligible staged item remains while proposing.
TakeoverPassFinish == \* Pass 1 completes after settling/parking eligible items
  /\ takeoverPass = "running" \* Pass 1 is running
  /\ takeoverInFlight = "none" \* nothing in flight
  /\ proposing \* Vera is proposing
  /\ ~\E i \in Items : itemState[i] = "staged" /\ CanSubmit(i, FALSE) \* nothing left to send
  /\ takeoverPass' = "done" \* Pass 1 ends
  /\ visibleRetryable' = ReportRetryable(itemState) \* visible retryable count
  /\ visibleParked' = ReportParked(itemState) \* visible parked count
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverInFlight, drainer, \* unchanged part 2
                 drainerInFlight, backoff, wakeFlags, reentrantFired, \* unchanged part 3
                 retriedFinal, lateVars, countVars>> \* rest unchanged

\* The background drainer atomically reads and clears wakeFlags while idle or
\* sleeping:
\*   - "now" starts a pass right away (waiting for the settling lock if serialized);
\*   - "retry" while idle enters sleeping with initial backoff (single sleep);
\*   - "reset" while sleeping restarts backoff from 1 without spinning at 0ms;
\*   - plain "retry" while already sleeping keeps the current sleep intact.
DrainerConsumeWake == \* drainer processes unified atomic wakeFlags
  /\ drainer \in {"idle", "sleeping"} \* drainer is not running a pass
  /\ wakeFlags /= {} \* at least one wake bit is pending
  /\ IF "now" \in wakeFlags \* immediate commit wake
     THEN /\ (SerializePasses => takeoverPass /= "running") \* waits for settling lock
          /\ drainer' = "running" \* begins a drain pass immediately
          /\ backoff' = IF "reset" \in wakeFlags THEN 0 ELSE backoff \* honors reset bit
          /\ wakeFlags' = {} \* clears all bits atomically
          /\ lateVisible' = StartsSeeingLate \* the new pass's cursor starts over
     ELSE IF drainer = "idle" \* retry wake while idle
     THEN /\ drainer' = "sleeping" \* enters single initial backoff sleep
          /\ backoff' = NextBackoff(0) \* initial backoff step
          /\ wakeFlags' = {} \* clears all bits atomically
          /\ UNCHANGED lateVisible \* no pass starts
     ELSE IF "reset" \in wakeFlags \* takeover/voided reset while already sleeping
     THEN /\ drainer' = "sleeping" \* restarts sleep from initial backoff
          /\ backoff' = NextBackoff(0) \* resets backoff to initial step
          /\ wakeFlags' = {} \* clears all bits atomically
          /\ UNCHANGED lateVisible \* no pass starts
     ELSE /\ drainer' = "sleeping" \* plain retry while already sleeping
          /\ UNCHANGED backoff \* keeps current backoff deadline
          /\ wakeFlags' = {} \* clears bit without early wakeup
          /\ UNCHANGED lateVisible \* no pass starts
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverPass, takeoverInFlight, \* unchanged part 2
                 drainerInFlight, reentrantFired, visibleRetryable, \* unchanged part 3
                 visibleParked, retriedFinal, lateReg, countVars>> \* rest unchanged

\* The drainer's bounded backoff timer expires while sleeping, starting a pass.
DrainerTimerFire == \* backoff deadline expires and starts a drain pass
  /\ drainer = "sleeping" \* drainer is sleeping on backoff
  /\ (SerializePasses => takeoverPass /= "running") \* waits for settling lock
  /\ drainer' = "running" \* begins a drain pass
  /\ wakeFlags' = {} \* folds any pending bits into this pass
  /\ backoff' = IF "reset" \in wakeFlags THEN 0 ELSE backoff \* honors raced reset bit
  /\ lateVisible' = StartsSeeingLate \* the new pass's cursor starts over
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverPass, takeoverInFlight, \* unchanged part 2
                 drainerInFlight, reentrantFired, visibleRetryable, \* unchanged part 3
                 visibleParked, retriedFinal, lateReg, countVars>> \* rest unchanged

\* Inside a drain pass, the drainer reads an eligible item: if refused and buggy
\* FinalStaysFinal = FALSE, flags retriedFinal; if already held and verifiable
\* (is_doc_registered or receipt/note), reconciles locally; else sends to Vera.
DrainerBeginSubmit(i) == \* drainer reconciles or starts submitting item i
  /\ drainer = "running" \* drainer pass is running
  /\ drainerInFlight = "none" \* no item currently in flight on drainer
  /\ CanSubmit(i, TRUE) \* item is eligible
  /\ IF itemState[i] = "refused" \* buggy retry of final refusal
     THEN /\ retriedFinal' = TRUE \* caught by INV_FinalStaysFinal
          /\ UNCHANGED <<drainerInFlight, itemState>> \* no chain submission needed
     ELSE IF CanReconcileHeld(i) \* already held on Vera and verifiable
     THEN /\ itemState' = [itemState EXCEPT ![i] = "settled"] \* reconciles without resubmitting
          /\ UNCHANGED <<drainerInFlight, retriedFinal>> \* no second RPC sent
     ELSE /\ drainerInFlight' = i \* item i is now in flight to Vera
          /\ UNCHANGED <<itemState, retriedFinal>> \* staged item waits for answer
  /\ UNCHANGED <<role, proposing, transientLeft, kind, providerHolds, \* unchanged part 1
                 effects, takeoverPass, takeoverInFlight, drainer, backoff, \* unchanged part 2
                 wakeFlags, reentrantFired, visibleRetryable, visibleParked, \* unchanged part 3
                 lateVars, countVars>> \* rest unchanged

\* Inside a drain pass, the drainer receives Vera's definitive answer for its
\* in-flight item while proposing. Good items settle (+1 effect); refusals park.
DrainerCompleteSubmit(i) == \* drainer finishes submitting item i
  /\ drainer = "running" \* drainer pass is running
  /\ drainerInFlight = i \* item i is the one in flight
  /\ proposing \* Vera is proposing
  /\ drainerInFlight' = "none" \* in-flight slot clears
  /\ IF kind[i] = "good" \* Vera accepts the item
     THEN /\ itemState' = [itemState EXCEPT ![i] = "settled"] \* record cleared once held
          /\ providerHolds' = [providerHolds EXCEPT ![i] = TRUE] \* Vera now holds item
          /\ effects' = [effects EXCEPT ![i] = IF @ < 2 THEN @ + 1 ELSE 2] \* applied once more
     ELSE /\ itemState' = [itemState EXCEPT ![i] = "refused"] \* final refusal parked
          /\ UNCHANGED <<providerHolds, effects>> \* Vera applied nothing
  /\ UNCHANGED <<role, proposing, transientLeft, kind, takeoverPass, \* unchanged part 1
                 takeoverInFlight, drainer, backoff, wakeFlags, \* unchanged part 2
                 reentrantFired, visibleRetryable, visibleParked, \* unchanged part 3
                 retriedFinal, lateVars, countVars>> \* counts refresh at pass end

\* Inside a drain pass that began after the late registration was staged, the
\* drainer submits it while proposing and Vera accepts it.
DrainerSettleLate == \* drainer settles the late registration
  /\ drainer = "running" \* drainer pass is running
  /\ proposing \* Vera is proposing
  /\ LateNeedsRetry \* this pass sees it and it is still owed
  /\ lateReg' = "settled" \* Vera holds it; its record is cleared
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverPass, takeoverInFlight, \* unchanged part 2
                 drainer, drainerInFlight, backoff, wakeFlags, reentrantFired, \* unchanged part 3
                 visibleRetryable, visibleParked, retriedFinal, lateVisible, \* unchanged part 4
                 countVars>> \* rest unchanged

\* Inside a drain pass, Vera applies item i, but the response is lost (models
\* RequestOutcome::Unknown -> Step::Retry in drain.rs) or local cleanup fails
\* with a storage error. The record stays staged and the drainer backs off.
DrainerAmbiguousSuccess(i) == \* Vera applied item i, but drainer could not clear local record
  /\ drainer = "running" \* drainer pass is running
  /\ drainerInFlight = i \* item i is the one in flight
  /\ proposing \* Vera is proposing
  /\ kind[i] = "good" \* Vera accepts and applies item i
  /\ ~providerHolds[i] \* first application on Vera
  /\ transientLeft > 0 \* bounded fault budget remains
  /\ LET baseBackoff == IF "reset" \in wakeFlags THEN 0 ELSE backoff \* honors mid-pass reset
         mustRetry == NeedsRetry(itemState) \/ LateNeedsRetry \/ "retry" \in wakeFlags \* retry needed
     IN \* apply ambiguous-success transition
       /\ drainerInFlight' = "none" \* in-flight slot clears
       /\ providerHolds' = [providerHolds EXCEPT ![i] = TRUE] \* Vera holds the applied item
       /\ effects' = [effects EXCEPT ![i] = IF @ < 2 THEN @ + 1 ELSE 2] \* applied once on Vera
       /\ transientLeft' = transientLeft - 1 \* consumes one transient fault
       /\ drainer' = IF mustRetry \* sleeps if retry needed
                     THEN "sleeping" \* waits on bounded backoff
                     ELSE "idle" \* returns to idle
       /\ backoff' = IF mustRetry \* computes next delay
                     THEN NextBackoff(baseBackoff) \* bounded exponential backoff
                     ELSE 0 \* resets backoff when idle
       /\ wakeFlags' = {} \* clears mid-pass wake bits atomically
       /\ visibleRetryable' = ReportRetryable(itemState) \* item still staged in outbox
       /\ visibleParked' = ReportParked(itemState) \* never parked as refused
  /\ UNCHANGED <<role, proposing, kind, itemState, takeoverPass, \* unchanged part 1
                 takeoverInFlight, reentrantFired, retriedFinal, \* unchanged part 2
                 lateVars, countVars>> \* rest unchanged

\* Inside a drain pass, the drainer hits a passing failure on its in-flight item.
\* The item stays staged (unless buggy PreserveOnTransient drops it), the pass
\* stops early, visible counts refresh, and the drainer sleeps on NextBackoff.
DrainerTransientFail(i) == \* drainer fails transiently on item i
  /\ drainer = "running" \* drainer pass is running
  /\ drainerInFlight = i \* item i is the one in flight
  /\ (~proposing \/ transientLeft > 0) \* passing failure occurs
  /\ LET nextState == \* outbox state after the transient fault
           IF PreserveOnTransient \* true in fixed code
           THEN itemState \* keeps item owed
           ELSE [itemState EXCEPT ![i] = "dropped"] \* bug: drops owed item
         baseBackoff == IF "reset" \in wakeFlags THEN 0 ELSE backoff \* honors mid-pass reset
         mustRetry == NeedsRetry(nextState) \/ LateNeedsRetry \/ "retry" \in wakeFlags \* retry needed
     IN \* apply state transition with nextState and baseBackoff
       /\ itemState' = nextState \* store state after fault
       /\ drainerInFlight' = "none" \* in-flight slot clears
       /\ transientLeft' = IF proposing /\ transientLeft > 0 \* decrement if proposing
                           THEN transientLeft - 1 \* consumes transient fault
                           ELSE transientLeft \* not proposing yet
       /\ drainer' = IF mustRetry \* sleeps if retry needed
                     THEN "sleeping" \* waits on bounded backoff
                     ELSE "idle" \* returns to idle
       /\ backoff' = IF mustRetry \* computes next delay
                     THEN NextBackoff(baseBackoff) \* bounded exponential backoff
                     ELSE 0 \* resets backoff when idle
       /\ wakeFlags' = {} \* clears mid-pass wake bits atomically
       /\ visibleRetryable' = ReportRetryable(nextState) \* visible retryable count
       /\ visibleParked' = ReportParked(nextState) \* visible parked count
  /\ UNCHANGED <<role, proposing, kind, providerHolds, effects, \* unchanged part 1
                 takeoverPass, takeoverInFlight, reentrantFired, \* unchanged part 2
                 retriedFinal, lateVars, countVars>> \* rest unchanged

\* The drainer finishes its pass once no eligible item remains to submit while
\* proposing (or while backup/unavailable). It atomically drains any mid-pass
\* wake bits, updates visible counts from one snapshot, and sleeps or goes idle.
DrainerFinishPass == \* drainer completes pass and schedules next wait
  /\ drainer = "running" \* drainer pass is running
  /\ drainerInFlight = "none" \* nothing in flight
  /\ ~\E i \in Items : CanSubmit(i, TRUE) /\ proposing \* nothing eligible left
  /\ ~(LateNeedsRetry /\ proposing) \* a late registration this pass sees is sent first
  /\ LET baseBackoff == IF "reset" \in wakeFlags THEN 0 ELSE backoff \* honors mid-pass reset
         mustRetry == NeedsRetry(itemState) \/ LateNeedsRetry \/ "retry" \in wakeFlags \* retry needed
     IN \* apply state transition for pass completion
       /\ drainer' = IF "now" \in wakeFlags THEN "running" \* immediate re-run on commit wake
                     ELSE IF mustRetry THEN "sleeping" \* sleeps iff retryable or re-entrant
                     ELSE "idle" \* returns to idle at rest
       /\ backoff' = IF "now" \in wakeFlags THEN baseBackoff \* keeps base backoff for rerun
                     ELSE IF mustRetry THEN NextBackoff(baseBackoff) \* bounded backoff
                     ELSE 0 \* resets backoff when idle
       /\ lateVisible' = IF "now" \in wakeFlags THEN StartsSeeingLate ELSE lateVisible \* rerun starts over
       /\ wakeFlags' = {} \* clears mid-pass wake bits atomically
       /\ visibleRetryable' = ReportRetryable(itemState) \* visible retryable count
       /\ visibleParked' = ReportParked(itemState) \* visible parked count
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverPass, takeoverInFlight, \* unchanged part 2
                 drainerInFlight, reentrantFired, retriedFinal, lateReg, countVars>> \* rest unchanged

\* owed_count begins: its registration scan reads the outbox as it is now.
CountBegin == \* reader opens its read and scans registrations
  /\ reader = "idle" \* no count in progress
  /\ reader' = "reading" \* between the two scans
  /\ readSnap' = itemState \* the state the read-only transaction sees
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverPass, takeoverInFlight, \* unchanged part 2
                 drainer, drainerInFlight, backoff, wakeFlags, reentrantFired, \* unchanged part 3
                 visibleRetryable, visibleParked, retriedFinal, lateVars, readCount>> \* rest unchanged

\* owed_count finishes: its change scan reads the same snapshot, or with
\* CountOneSnapshot = FALSE the outbox as it is by then, after passes moved it.
CountFinish == \* reader scans changes and reports the count
  /\ reader = "reading" \* the registration scan is done
  /\ reader' = "idle" \* count done
  /\ readCount' = IF CountOneSnapshot \* fixed code: one read-only transaction
                  THEN CountOf(readSnap) \* both scans see the same state
                  ELSE [retryable |-> Cardinality({i \in Items : \* bug: separate views
                                        IF i = "reg" THEN ItemRetryable(readSnap, i)
                                        ELSE ItemRetryable(itemState, i)}),
                        parked |-> Cardinality({i \in Items : \* changes from the live store
                                        IF i = "reg" THEN ItemParked(readSnap, i)
                                        ELSE ItemParked(itemState, i)})]
  /\ UNCHANGED <<role, proposing, transientLeft, kind, itemState, \* unchanged part 1
                 providerHolds, effects, takeoverPass, takeoverInFlight, \* unchanged part 2
                 drainer, drainerInFlight, backoff, wakeFlags, reentrantFired, \* unchanged part 3
                 visibleRetryable, visibleParked, retriedFinal, lateVars, readSnap>> \* rest unchanged

\* When everything is at rest, the system may stutter without deadlocking.
Stutter == \* quiescent stutter step
  /\ role = "active" \* takeover happened
  /\ proposing \* Vera is proposing
  /\ takeoverPass = "done" \* Pass 1 finished
  /\ drainer = "idle" \* drainer is idle
  /\ wakeFlags = {} \* no wake bits pending
  /\ UNCHANGED vars \* nothing moves

\* One of these actions happens at each step.
Next == \* next-state disjunction of all actions
  \/ TakeOver \* backup becomes active and begins Pass 1
  \/ BecomeProposing \* active Vera node starts proposing
  \/ ReentrantSettleOwed \* re-entrant OweAgain::settle_owed wakes drainer without blocking
  \/ TakeoverPassFinish \* Pass 1 finishes when nothing eligible remains
  \/ DrainerConsumeWake \* drainer atomically consumes wakeFlags
  \/ DrainerTimerFire \* drainer backoff timer expires
  \/ DrainerSettleLate \* drainer settles the late registration it sees
  \/ DrainerFinishPass \* drainer finishes pass and updates visible counts
  \/ CountBegin \* owed_count scans registrations
  \/ CountFinish \* owed_count scans changes and reports
  \/ Stutter \* system rests cleanly without deadlocking
  \/ \E i \in Items : \* per-item submission and fault actions
       \/ TakeoverBeginSubmit(i) \* Pass 1 reconciles or sends item i to Vera
       \/ TakeoverCompleteSubmit(i) \* Pass 1 receives Vera answer for item i
       \/ TakeoverAmbiguousSuccess(i) \* Pass 1 applied item i but lost answer / cleanup failed
       \/ TakeoverTransientFail(i) \* Pass 1 hits passing fault on item i
       \/ DrainerBeginSubmit(i) \* drainer reconciles or sends item i to Vera
       \/ DrainerCompleteSubmit(i) \* drainer receives Vera answer for item i
       \/ DrainerAmbiguousSuccess(i) \* drainer applied item i but lost answer / cleanup failed
       \/ DrainerTransientFail(i) \* drainer hits passing fault on item i

\* Complete specification with fairness so takeover, proposing, and
\* background retries keep making progress until settled.
Spec == \* temporal formula combining safety and fairness
  /\ Init \* starts in valid initial state
  /\ [][Next]_vars \* every step follows Next or stutters
  /\ SF_vars(TakeOver) \* takeover eventually happens even if drainer runs
  /\ WF_vars(BecomeProposing) \* active Vera eventually starts proposing
  /\ WF_vars(TakeoverPassFinish) \* Pass 1 eventually finishes
  /\ WF_vars(DrainerConsumeWake) \* pending wake bits are eventually consumed
  /\ WF_vars(DrainerTimerFire) \* sleeping backoff timer eventually fires
  /\ SF_vars(DrainerSettleLate) \* a pass that sees the late registration sends it
  /\ WF_vars(DrainerFinishPass) \* drain pass eventually finishes
  /\ \A i \in Items : \* fairness for per-item submission actions
       /\ WF_vars(TakeoverBeginSubmit(i)) \* Pass 1 eventually starts eligible item
       /\ WF_vars(TakeoverCompleteSubmit(i)) \* in-flight Pass 1 item eventually completes
       /\ WF_vars(TakeoverTransientFail(i)) \* Pass 1 does not hang while not proposing
       /\ WF_vars(DrainerBeginSubmit(i)) \* drainer eventually starts eligible item
       /\ WF_vars(DrainerCompleteSubmit(i)) \* in-flight drainer item eventually completes
       /\ WF_vars(DrainerTransientFail(i)) \* in-flight drainer RPC eventually returns fault

\* Safety promise 1: no owed item is ever dropped, and an item marked settled
\* is truly held by Vera.
INV_NothingDropped == \* invariant proving nothing owed is lost
  \A i \in Items : \* holds for both registration and relationship change
    /\ itemState[i] /= "dropped" \* never silently dropped
    /\ (itemState[i] = "settled" => providerHolds[i]) \* settled implies Vera holds it

\* Safety promise 2: no owed item is ever applied more than once on Vera.
INV_AtMostOnce == \* invariant proving at-most-once execution
  \A i \in Items : effects[i] <= 1 \* Vera never applies any item twice

\* Safety promise 3: a final refusal is never retried automatically.
INV_FinalStaysFinal == \* invariant proving final refusals stay final
  ~retriedFinal \* refused item is never resubmitted automatically

\* Safety promise 4: retry backoff never exceeds its configured cap.
INV_BackoffBounded == \* invariant proving backoff stays bounded
  backoff <= MaxBackoff \* backoff never exceeds MaxBackoff

\* Safety promise 5: whenever no pass is mid-flight, the visible counts match
\* the durable outbox exactly.
INV_VisibleCountAccurate == \* invariant proving visible counts match durable store
  (drainer /= "running" /\ takeoverPass /= "running") => \* checked at rest between passes
    /\ visibleRetryable = StoredRetryable(itemState) \* retryable count exact
    /\ visibleParked = StoredParked(itemState) \* parked count exact

\* Safety promise 6: a relationship change never settles before its document's
\* registration is held by Vera.
INV_RegBeforeChange == \* invariant proving registration-before-change order
  itemState["chg"] = "settled" => providerHolds["reg"] \* registration must land first

\* Safety promise 7: a finished count is the count of the one outbox state its
\* read began on.
INV_CountFromOneSnapshot == \* invariant proving owed_count reads one snapshot
  reader = "idle" => readCount = CountOf(readSnap) \* the count of the state it read

\* Liveness promise: every good item settles (with "chg" settling whenever
\* "reg" is also good), the late registration settles, every final refusal
\* stays refused, and the visible retryable count reaches zero (even when reg
\* is refused, since chg counts as parked).
LIVE_RetryableSettles == \* temporal liveness property for automatic retry
  <>[] ( \* eventually holds forever
    /\ (kind["reg"] = "good" => (itemState["reg"] = "settled" /\ providerHolds["reg"])) \* good reg settles
    /\ (kind["reg"] = "final_refusal" => itemState["reg"] = "refused") \* bad reg stays refused
    /\ (kind["reg"] = "good" /\ kind["chg"] = "good" => \* when both good
          (itemState["chg"] = "settled" /\ providerHolds["chg"])) \* good chg settles too
    /\ (kind["reg"] = "good" /\ kind["chg"] = "final_refusal" => \* when reg good and chg bad
          itemState["chg"] = "refused") \* bad chg stays refused
    /\ lateReg /= "staged" \* the late registration does not stay owed
    /\ visibleRetryable = 0 \* nothing retryable remains
  ) \* end of eventually-always liveness block

====
