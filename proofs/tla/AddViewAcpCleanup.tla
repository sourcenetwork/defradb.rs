---- MODULE AddViewAcpCleanup ----
\* An AddView registers its views' ACP objects at an external provider before
\* the transaction that defines the views. A request that gives up must undo
\* the objects it registered, one object at a time, without taking back an
\* object a committed view depends on. A twin AddView may have checked the
\* provider before cleanup claimed the object; cleanup must leave a tombstone
\* so the twin checks and registers the object again before committing.
\* This models DbTransactionRegistry::add_view_collections,
\* abandon_view_acp_registrations, DB::claim_view_acp_cleanup,
\* DB::finish_view_acp_cleanup, DbTxn::stage_view_acp_registration and
\* OwedAcpRegistration::run_keeping_prefix in crates/database/db/src.
\* prepare_view_collection_registrations lives in txn/view_acp.rs.
CONSTANTS TrackPrefix, CheckCatalog, PerObject, HonorActionRecord, Tombstone, TwinAfterRead, AtomicClaim, PartialTwin, TrackAction, SettleOnlyTracked, AllowCleanupErrors
\* AllowCleanupErrors includes failed storage claims and failed provider calls.
\* With errors disabled, the no-orphan check assumes those operations succeed.
\* Per-object steps abstract a provider batch: the loop tries every member
\* even after the first error. Marker settlement itself is assumed to succeed
\* here; failures of that write are not modeled.
\* SettleOnlyTracked is the Rust guard that settles only an existing action lease.
\* TrackPrefix records whether a partial provider registration remembers its prefix.
\* CheckCatalog keeps cleanup from taking an object a committed view already uses.
\* PerObject decides one object at a time instead of abandoning the whole batch.
\* HonorActionRecord reads the request's durable record before cleanup.
\* Tombstone leaves a finished cleanup marker that forces a later AddView to re-register.
\* TwinAfterRead enables the twin that checked the provider after the catalog read.
\* AtomicClaim makes the catalog read and the cleanup claim one transaction.
\* PartialTwin makes the twin commit only the first view.
\* TrackAction gives the AddView a durable record, written before any provider
\* registration and deleted by the commit that adds the views. "Action record"
\* here is that record. In the code it is the request's standalone cleanup
\* obligation: DbTransactionRegistry::add_view_collections checkpoints it before
\* it calls the provider, add_view_attempt retires it in the AddView transaction
\* (DB::retire_standalone_view_cleanup), and settle_failed_add_view reads whether
\* it is still owed (DB::standalone_view_cleanup_is_owed) to learn if a lost
\* commit landed. It is not the REFRESH_DATASTORE build record: stage_build_records
\* writes that one inside the AddView transaction, so it exists only once the views
\* do, cleanup never reads it, and ViewTxnBuildStart models it.
Objects == {"first", "second"} \* The provider objects of a two-view AddView.
VARIABLES phase, outcome, actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors \* Request, provider, and durable state.
vars == <<phase, outcome, actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* Every value a step may change.

Init == \* Nothing is registered, committed, or cleaned up yet.
  /\ phase = "start" \* The request has not reached the provider.
  /\ outcome = "none" \* It has no commit outcome yet.
  /\ actionTracked = TrackAction \* An AddView that registers objects has its record.
  /\ actionRecord = TrackAction \* It is durable before provider registration.
  /\ reg = [o \in Objects |-> FALSE] \* The provider holds neither object.
  /\ mine = {} \* The request has not recorded any object as registered by it.
  /\ needed = {} \* No committed view depends on an object yet.
  /\ seen = {} \* Cleanup has not read the catalog.
  /\ claimed = {} \* Cleanup has claimed no object.
  /\ cleaned = {} \* No finished cleanup tombstone exists.
  /\ attempted = {} \* Cleanup has unregistered nothing.
  /\ actionFailed = FALSE \* The refresh action has not been failed.
  /\ twinChecked = {} \* The twin has not checked the provider.
  /\ cleanupErrors = {} \* No failed claim or provider error has been observed.

RegisterAll == \* The provider registers every object of this request.
  /\ phase = "start" /\ phase' = "registered" \* Registration runs before the commit attempt, after the action record.
  /\ reg' = [o \in Objects |-> TRUE] \* The provider holds both objects.
  /\ mine' = Objects \* The request remembers both as its registrations.
  /\ UNCHANGED <<outcome, actionTracked, actionRecord, needed, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* Registration commits no view and cleans nothing.

\* The record, already written, stays for cleanup to read.
RegisterPartial == \* The provider registers the first object and refuses the second.
  /\ phase = "start" /\ phase' = "ended" /\ outcome' = "failed" \* The refusal is a known failure.
  /\ reg' = [reg EXCEPT !["first"] = TRUE] \* The provider holds the first object anyway.
  /\ mine' = IF TrackPrefix THEN {"first"} ELSE {} \* The forgotten-prefix bug records nothing to clean.
  /\ UNCHANGED <<actionTracked, actionRecord, needed, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* A refusal defines no view.

TwinCheck == \* A twin checks the provider after this request read the catalog.
  /\ phase = "read" /\ TwinAfterRead \* This is the registration check before cleanup's claim.
  /\ twinChecked' = mine \* It sees the objects this request registered still present.
  /\ UNCHANGED <<phase, outcome, actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, actionFailed, cleanupErrors>> \* A check changes only what the twin remembers.

TwinReregister == \* A twin whose object got a cleanup tombstone registers it again before commit.
  /\ phase = "done" /\ TwinAfterRead \* The tombstone exists after cleanup finished.
  /\ \E o \in twinChecked: o \in cleaned \* At least one object the twin checked was cleaned.
  /\ reg' = [o \in Objects |-> IF o \in twinChecked /\ o \in cleaned THEN TRUE ELSE reg[o]] \* The provider holds every tombstoned twin object again.
  /\ cleaned' = cleaned \ twinChecked \* Re-registration clears the twin's tombstones.
  /\ UNCHANGED <<phase, outcome, actionTracked, actionRecord, mine, needed, seen, claimed, attempted, actionFailed, twinChecked, cleanupErrors>> \* Re-registration defines no view.

TwinCommit == \* A twin from the same creator commits its view or views.
  /\ needed = {} \* Its definitions do not exist yet.
  /\ \/ phase \in {"registered", "ended"} \* It may commit before this request's cleanup reads the catalog.
     \/ phase = "read" /\ TwinAfterRead /\ ~AtomicClaim \* Without an atomic claim it may commit after the read.
  /\ (Tombstone => \A o \in twinChecked: reg[o]) \* A tombstoned object must be re-registered first.
  /\ reg' = [o \in Objects |-> TRUE] \* Before cleanup the twin finds or makes the objects.
  /\ needed' = IF PartialTwin THEN {"first"} ELSE Objects \* Its committed views depend on these objects.
  /\ UNCHANGED <<phase, outcome, actionTracked, actionRecord, mine, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* The twin changes nothing else this request remembers.

TwinCommitAfterCleanup == \* A twin that checked before the claim commits after cleanup.
  /\ phase = "done" /\ twinChecked /= {} /\ needed = {} \* The twin has no committed view yet.
  /\ (Tombstone => \A o \in twinChecked: reg[o]) \* Without a tombstone the twin never notices an unregistered object.
  /\ needed' = twinChecked \* Its committed view depends on the objects it checked and kept.
  /\ UNCHANGED <<phase, outcome, actionTracked, actionRecord, reg, mine, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* The commit does not register anything itself.

CommitOk == \* This request commits and learns that it landed.
  /\ phase = "registered" /\ needed = {} \* Its definitions do not exist yet.
  /\ phase' = "done" /\ outcome' = "committed" /\ needed' = Objects \* The committed views now depend on both objects.
  /\ actionRecord' = FALSE \* The same commit deleted the record.
  /\ UNCHANGED <<actionTracked, reg, mine, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* Success cleans nothing.

CommitFail == \* The commit answers a known failure.
  /\ phase = "registered" /\ phase' = "ended" /\ outcome' = "failed" \* The view was not defined.
  /\ UNCHANGED <<actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* A failed commit writes no definition.

CommitUnknownLanded == \* The commit lands and its answer is lost.
  /\ phase = "registered" /\ needed = {} \* The request wrote its views before the answer was lost.
  /\ phase' = "ended" /\ outcome' = "unknown" /\ needed' = Objects \* The views exist, but the request cannot know.
  /\ actionRecord' = FALSE \* The landed commit deleted the action record.
  /\ UNCHANGED <<actionTracked, reg, mine, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* The lost answer changes no provider object.

CommitUnknownLost == \* The commit does not land and its answer is lost.
  /\ phase = "registered" /\ phase' = "ended" /\ outcome' = "unknown" \* The request sees the same error.
  /\ UNCHANGED <<actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* Nothing durable was written.

Keep == \* A request keeps everything when its record is gone.
  /\ phase = "ended" /\ outcome = "unknown" \* The answer was lost.
  /\ actionTracked /\ ~actionRecord /\ HonorActionRecord \* The durable record proves the deleting commit landed.
  /\ phase' = "done" \* The request returns its error without cleanup.
  /\ UNCHANGED <<outcome, actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* A landed commit keeps its objects and action outcome.

ReadCatalog == \* Cleanup reads which views are defined.
  /\ phase = "ended" \* A known failure, or an unknown one whose action record did not prove landing.
  /\ (outcome = "failed" \/ (outcome = "unknown" /\ (~actionTracked \/ ~HonorActionRecord \/ actionRecord))) \* Only the uncertain landed case is kept.
  /\ phase' = "read" /\ seen' = needed \* It remembers every object committed views use.
  /\ UNCHANGED <<outcome, actionTracked, actionRecord, reg, mine, needed, claimed, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* Reading changes nothing.

Eligible == IF ~CheckCatalog THEN mine \ attempted ELSE IF PerObject /\ seen /= {} THEN (mine \ seen) \ attempted ELSE IF ~PerObject /\ seen /= {} THEN {} ELSE (mine \ seen) \ attempted \* Per-object cleanup skips only objects the catalog showed in use or cleanup already took.

ClaimCleanup == \* Cleanup claims one object before unregistering it.
  /\ phase = "read" \* It follows the catalog read.
  /\ \E o \in Eligible: phase' = "claimed" /\ claimed' = {o} \* The claim conflicts with a twin that later writes its registration.
  /\ UNCHANGED <<outcome, actionTracked, actionRecord, reg, mine, needed, seen, cleaned, attempted, actionFailed, twinChecked, cleanupErrors>> \* Claiming changes no provider object.

ClaimError == \* A storage claim fails before any provider work for this object.
  /\ AllowCleanupErrors /\ phase = "read" /\ Eligible /= {} \* A claim was needed but could not be written.
  /\ phase' = "done" /\ cleanupErrors' = cleanupErrors \cup {"claim"} \* Return without touching this object's registration.
  /\ actionFailed' = (actionFailed \/ (~SettleOnlyTracked \/ actionTracked)) \* Action settlement is separate from provider cleanup.
  /\ UNCHANGED <<outcome, actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, twinChecked>> \* No claim or provider state was changed.

Undo(providerOk) == \* Cleanup attempts provider removal and then settles its claim.
  /\ phase = "claimed" /\ claimed /= {} \* It acts only on a claimed object.
  /\ (providerOk \/ AllowCleanupErrors) \* A provider may fail before removing the object.
  /\ cleanupErrors' = IF providerOk THEN cleanupErrors ELSE cleanupErrors \cup claimed \* Remember which removals did not succeed.
  /\ \E o \in claimed: attempted' = attempted \cup {o} \* Do not retry this object during this cleanup.
  /\ reg' = [o \in Objects |-> IF providerOk /\ o \in claimed THEN FALSE ELSE reg[o]] \* Only successful removal changes provider state.
  /\ cleaned' = IF Tombstone THEN cleaned \cup claimed ELSE cleaned \* A tombstone makes the next AddView check the provider again.
  /\ actionFailed' = IF SettleOnlyTracked THEN actionTracked ELSE TRUE \* Only a request with a record has one to settle.
  /\ phase' = "read" /\ claimed' = {} \* Continue with any remaining eligible objects.
  /\ UNCHANGED <<outcome, actionTracked, actionRecord, mine, needed, seen, twinChecked>> \* Undo defines and forgets no view.

FinishCleanup == \* Cleanup ends once no eligible object remains.
  /\ phase = "read" /\ Eligible = {} \* Nothing has to be claimed or unregistered.
  /\ phase' = "done" \* The request returns its failure or uncertainty.
  /\ actionFailed' = (actionFailed \/ ((~SettleOnlyTracked \/ actionTracked) /\ (mine \ attempted) /= {})) \* Settle only the action this request actually registered.
  /\ UNCHANGED <<outcome, actionTracked, actionRecord, reg, mine, needed, seen, claimed, cleaned, attempted, twinChecked, cleanupErrors>> \* Finishing has no provider effect.

Next == RegisterAll \/ RegisterPartial \/ TwinCheck \/ TwinReregister \/ TwinCommit \/ TwinCommitAfterCleanup \/ CommitOk \/ CommitFail \/ CommitUnknownLanded \/ CommitUnknownLost \/ Keep \/ ReadCatalog \/ ClaimCleanup \/ ClaimError \/ Undo(TRUE) \/ Undo(FALSE) \/ FinishCleanup \/ UNCHANGED vars \* Any listed step, or waiting.
Spec == Init /\ [][Next]_vars \* Start empty and take only the listed steps.

\* Every object a committed view depends on stays registered.
INV_CommittedKeeps == \A o \in needed: reg[o]
\* An unknown commit proved landed by its missing record keeps its objects and settles nothing.
INV_UnknownSettled == outcome = "unknown" /\ actionTracked /\ ~actionRecord => (attempted = {} /\ ~actionFailed)
\* An AddView without an action record cleans up without settling an action.
INV_NoActionSettles == actionTracked \/ ~actionFailed
\* A known failed request that could claim its cleanup leaves only used objects
\* or objects whose provider removal failed.
INV_NoOrphan == (phase = "done" /\ outcome = "failed" /\ twinChecked = {} /\ "claim" \notin cleanupErrors) =>
  \A o \in Objects : reg[o] => o \in (needed \cup cleanupErrors)
\* A provider error does not prevent settlement of that claim when its marker write succeeds.
INV_ProviderErrorSettlesClaim == (phase = "read") => ((cleanupErrors \cap Objects) \subseteq cleaned)
====
