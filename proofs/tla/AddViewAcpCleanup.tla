---- MODULE AddViewAcpCleanup ----
\* An AddView registers its views' objects at an external ACP provider before
\* the commit that defines the views. A request that gives up must take back
\* what it registered. It must not take back an object a committed view
\* depends on: an identical AddView from the same creator (the twin) may have
\* committed meanwhile and adopted the object. It must take back nothing, and
\* fail no refresh action, while it does not know whether its own commit
\* landed. A provider that registers the first object and refuses the second
\* has still registered the first, and the request undoes it.
\* The request also starts a refresh action per materialized view, and commits
\* its start records before it waits at the action-start gate. A request
\* dropped at that gate has no ACP objects yet; it must still clear the
\* actions it announced. Cleanup must own their leases before the first
\* suspension after the start records commit, or nothing can clear them and
\* ListActions reports IN_PROGRESS forever.
\* The cleanup record that keeps an owed unregistration is written before the
\* provider call, and the owed-work sweep retries it after an outage. A batch
\* whose record did not reach the store is lost to the sweep. The record also
\* keeps what lets the node act for the creator, in the outbox's own shape and
\* bounds: the node's key for that DID or the delegation the AddView carried
\* (acp::OwedAuthority, crates/engine/acp/src/outbox/record.rs). Without it a
\* sweep after the request is gone presents nothing, the provider refuses
\* every attempt, and the object stays registered for ever: PersistAuthority
\* is that guard, and INV_OwedAuthorized is what its loss violates.
\* The registration runs in a task that outlives the request and answers it
\* over a channel. Between that answer and the request taking the objects into
\* its guard, the request can be dropped with the answer unread. The task keeps
\* the objects until the request acknowledges taking them, and cleans them up
\* itself when that acknowledgement never comes: HoldUntilTaken is that guard,
\* and without it the unread answer's objects stay registered (INV_NoOrphan).
\* This models DbTransactionRegistry::add_view_collections, RegistrationCleanup,
\* DB::abandon_view_acp_registrations and settle_uncommitted_view in
\* crates/database/db/src/txn/registry/views.rs,
\* crates/database/db/src/view/cleanup.rs DB::stage_view_acp_cleanup,
\* DB::settle_view_acp_cleanup and DB::resume_view_acp_cleanup,
\* crates/database/db/src/view/ops.rs commit_may_have_landed,
\* DB::stage_refresh_action_starts and DB::wait_action_start_gate, and
\* OwedAcpRegistration::run_keeping_prefix and OwedAcpRegistration::unregister
\* in crates/database/db/src/txn/mod.rs. The undo uses the provider's archive
\* operation when it has one, falling back to unregister for local state.
\* The code reads the catalog and then unregisters, in two steps. A twin that
\* commits between the two still loses its object: TwinAfterRead plants that
\* twin, and the KnownGap run shows the loss. After an unknown commit that did
\* not land, the objects stay registered and the action stays in progress.
CONSTANTS
  TrackPrefix,      \* Record what a part-way registration registered.
  KeepOnUnknown,    \* Clean up only a commit whose failure is certain.
  CheckCatalog,     \* Skip the objects the catalog shows a committed view using.
  TwinAfterRead,    \* The known gap: a twin commits after the catalog read.
  OwnAtGate,        \* Cleanup owns the action leases before the action-start gate.
  JournalDurable,   \* The cleanup record reaches the store before the provider call.
  PersistAuthority, \* The record keeps the delegation the AddView registered with.
  HoldUntilTaken    \* The registration task keeps the objects until the request takes them.
Objects == {"first", "second"} \* One provider object per view of the request.
VARIABLES phase, outcome, reg, mine, needed, seen, undone, actionFailed,
          action, durable, owedObjects, authority \* The request, the provider, the catalog, cleanup, its journal, and the record's authority.
vars == <<phase, outcome, reg, mine, needed, seen, undone, actionFailed,
         action, durable, owedObjects, authority>> \* These are all the tracked values.
Init == \* Nothing is registered and no view is defined.
  /\ phase = "start" /\ outcome = "none" \* The request has not registered or committed yet.
  /\ reg = [o \in Objects |-> FALSE] \* The provider holds none of the objects.
  /\ mine = {} /\ needed = {} /\ seen = {} \* The request owns nothing, no committed view needs anything, no catalog was read.
  /\ undone = {} /\ actionFailed = FALSE \* Cleanup has unregistered nothing and failed no action.
  /\ action = "none" /\ durable = FALSE /\ owedObjects = {} \* No refresh action is announced and nothing is owed in the journal.
  /\ authority = FALSE \* Nothing has recorded what lets the node act for the creator.
StartActions == \* The start records commit and the request waits at the action-start gate.
  /\ phase = "start" /\ phase' = "gate" \* Registration comes after the gate in the code.
  /\ action' = "in_progress" \* Every materialized view's action is public from here.
  /\ UNCHANGED <<outcome, reg, mine, needed, seen, undone, actionFailed, durable, owedObjects, authority>> \* The gate defines no view and owes nothing yet.
GatePassed == \* The gate lets the request go on to register.
  /\ phase = "gate" /\ phase' = "released" \* Registration runs after the gate.
  /\ UNCHANGED <<outcome, reg, mine, needed, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* Waiting changes nothing.
DropAtGate == \* The caller is dropped while it waits at the gate.
  /\ phase = "gate" /\ phase' = "ended" /\ outcome' = "cancelled" \* The request ends without committing.
  /\ action' = IF OwnAtGate THEN "cleared" ELSE "in_progress" \* Nothing can clear a lease the guard never held.
  /\ UNCHANGED <<reg, mine, needed, seen, undone, actionFailed, durable, owedObjects, authority>> \* No object is registered yet and nothing is owed.
RegisterAll == \* The provider registers every object of the request, and the task answers.
  /\ phase \in {"start", "released"} /\ phase' = "answered" \* Registration runs once, before the commit.
  /\ reg' = [o \in Objects |-> TRUE] \* The provider holds both objects; the answer carrying them is not read yet.
  /\ UNCHANGED <<outcome, mine, needed, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* Registering defines no view and cleans nothing.
RegisterPartial == \* The provider registers the first object and refuses the second, and the task answers.
  /\ phase \in {"start", "released"} /\ phase' = "answeredPartial" \* The refusal is in the answer, not read yet.
  /\ reg' = [reg EXCEPT !["first"] = TRUE] \* The first object is registered at the provider all the same.
  /\ UNCHANGED <<outcome, mine, needed, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* No view was defined and cleanup has not run.
\* The objects an answer carries. The forgotten-prefix bug carries none for a
\* registration that failed part way.
Answered == IF phase = "answered" THEN Objects ELSE IF TrackPrefix THEN {"first"} ELSE {}
Take == \* The request reads the answer, puts its objects in its guard and acknowledges.
  /\ phase \in {"answered", "answeredPartial"} \* The answer is waiting in the channel.
  /\ phase' = IF phase = "answered" THEN "registered" ELSE "ended" \* A partial answer ends the request.
  /\ outcome' = IF phase = "answered" THEN outcome ELSE "failed" \* The refusal is a known failure.
  /\ mine' = Answered \* From here the guard owns them, and the task lets them go.
  /\ UNCHANGED <<reg, needed, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* Taking defines and undoes nothing.
DropBeforeTaken == \* The caller is dropped with the answer sent and unread.
  /\ phase \in {"answered", "answeredPartial"} /\ phase' = "ended" /\ outcome' = "cancelled" \* The request ends without committing.
  /\ mine' = IF HoldUntilTaken THEN Answered ELSE {} \* Without the guard nobody holds what the unread answer carried.
  /\ action' = IF action = "in_progress" THEN "cleared" ELSE action \* The guard has owned the leases since the gate, and clears them.
  /\ UNCHANGED <<reg, needed, seen, undone, actionFailed, durable, owedObjects, authority>> \* The drop itself unregisters nothing.
TwinCommit == \* An identical AddView from the same creator commits its views.
  /\ needed = {} \* The views are not defined yet.
  /\ \/ phase \in {"start", "gate", "released", "answered", "answeredPartial", "registered", "ended"} \* The twin commits while this request waits, or after it gave up and before it reads the catalog.
     \/ phase = "read" /\ TwinAfterRead \* The known gap: the twin commits after this request read the catalog.
  /\ reg' = [o \in Objects |-> TRUE] \* The twin finds or makes each registration and takes it as settled.
  /\ needed' = Objects \* Its committed views depend on both objects from now on.
  /\ UNCHANGED <<phase, outcome, mine, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* The twin changes nothing this request remembers.
CommitOk == \* This request's own commit lands and it learns so.
  /\ phase = "registered" /\ needed = {} \* Only a request whose views are still undefined can define them.
  /\ phase' = "done" /\ outcome' = "committed" /\ needed' = Objects \* The views are defined and depend on the objects. No cleanup follows.
  /\ action' = "none" \* The committed action is completed, not left in progress.
  /\ UNCHANGED <<reg, mine, seen, undone, actionFailed, durable, owedObjects, authority>> \* Success takes nothing back.
CommitFail == \* The attempt ends with an error that says nothing was committed.
  /\ phase = "registered" /\ phase' = "ended" /\ outcome' = "failed" \* A build error or the twin's definition ends the request.
  /\ UNCHANGED <<reg, mine, needed, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* A failed commit writes nothing.
CommitUnknownLanded == \* The commit lands and its answer is lost.
  /\ phase = "registered" /\ needed = {} \* The views were still undefined, so this commit defines them.
  /\ phase' = "ended" /\ outcome' = "unknown" /\ needed' = Objects \* The request cannot tell, but its views are committed.
  /\ UNCHANGED <<reg, mine, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* The commit touches no registration.
CommitUnknownLost == \* The commit does not land and its answer is lost.
  /\ phase = "registered" /\ phase' = "ended" /\ outcome' = "unknown" \* The request sees the same error as when the commit landed.
  /\ UNCHANGED <<reg, mine, needed, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* Nothing was written.
Keep == \* An unknown outcome ends the request with everything kept.
  /\ phase = "ended" /\ outcome = "unknown" /\ KeepOnUnknown \* The guard: the commit may have landed.
  /\ phase' = "done" \* The request returns its error and does no cleanup.
  /\ UNCHANGED <<outcome, reg, mine, needed, seen, undone, actionFailed, action, durable, owedObjects, authority>> \* No object is unregistered and no action is failed.
ReadCatalog == \* Cleanup reads which views are defined now, and writes its record.
  /\ phase = "ended" \* It runs only once the request has ended.
  /\ (outcome = "failed" \/ outcome = "cancelled" \/ ~KeepOnUnknown) \* The cleans-on-unknown bug comes here after a lost answer too.
  /\ phase' = "read" /\ seen' = needed \* It remembers the objects committed views depend on.
  /\ durable' = JournalDurable \* The owed record is written before the provider call, if the store keeps it.
  /\ authority' = PersistAuthority \* With the guard, the record keeps the delegation the AddView presented; without it, nothing records what lets the sweep act for the creator.
  /\ UNCHANGED <<outcome, reg, mine, needed, undone, actionFailed, action, owedObjects>> \* Reading keeps the request's outcome and the provider's objects.
Undo == \* The provider answers, and cleanup unregisters the request's objects and fails its refresh action.
  /\ phase = "read" /\ phase' = "done" \* It runs once, after the catalog read.
  /\ undone' = IF CheckCatalog THEN mine \ seen ELSE mine \* The unchecked bug drops an object the catalog showed a committed view using.
  /\ reg' = [o \in Objects |-> (reg[o] /\ o \notin undone')] \* The provider forgets exactly the dropped objects.
  /\ actionFailed' = (outcome = "failed") \* The refresh action is recorded as failed.
  /\ action' = IF outcome = "failed" /\ action = "in_progress" THEN "error" ELSE action \* A failed build reports an error; a cancelled one was already cleared.
  /\ UNCHANGED <<outcome, mine, needed, seen, durable, owedObjects, authority>> \* Cleanup defines and forgets no view.
Outage == \* The provider refuses or is unreachable, so the record stays owed.
  /\ phase = "read" /\ phase' = "owed" \* The sweep will retry it.
  /\ owedObjects' = mine \ seen \* What it still has to take back.
  /\ UNCHANGED <<outcome, reg, mine, needed, seen, undone, actionFailed, action, durable, authority>> \* A failed call unregisters nothing.
Sweep == \* The owed-work sweep retries a record that reached the store, with the authority kept with it.
  /\ phase = "owed" /\ durable /\ authority \* The sweep can only see a durable record, and can act for the creator only with recorded authority.
  /\ phase' = "done" \* It settles once the provider answers.
  /\ reg' = [o \in Objects |-> (reg[o] /\ o \notin owedObjects)] \* The provider forgets what was owed.
  /\ undone' = undone \cup owedObjects \* Those objects are taken back after all.
  /\ actionFailed' = (outcome = "failed") \* A retried cleanup still fails the action it abandoned.
  /\ UNCHANGED <<outcome, mine, needed, seen, action, durable, owedObjects, authority>> \* The sweep defines and forgets no view.
Next == StartActions \/ GatePassed \/ DropAtGate \/ RegisterAll \/ RegisterPartial \/ Take \/ DropBeforeTaken
     \/ TwinCommit \/ CommitOk \/ CommitFail \/ CommitUnknownLanded \/ CommitUnknownLost
     \/ Keep \/ ReadCatalog \/ Undo \/ Outage \/ Sweep \/ UNCHANGED vars \* Any listed step, or waiting.
Spec == Init /\ [][Next]_vars \* Start empty and take only the listed steps.
\* Every object a committed view depends on stays registered.
INV_CommittedKeeps == \A o \in needed : reg[o] \* A defined view never loses its object.
\* A request that does not know its commit's outcome unregisters nothing and fails no action.
INV_UnknownUntouched == outcome = "unknown" => (undone = {} /\ ~actionFailed) \* The commit may have landed.
\* A request that failed for certain, or was cancelled, leaves no object
\* registered that no committed view uses.
INV_NoOrphan == (phase = "done" /\ outcome \in {"failed", "cancelled"}) => \A o \in Objects : reg[o] => o \in needed \* What it registered is undone.
\* A cancelled request leaves no action in progress.
INV_CancelledClears == outcome = "cancelled" => action # "in_progress" \* The guard owns the leases before the gate.
\* An owed unregistration survives for the sweep to retry.
INV_OwedDurable == phase = "owed" => durable \* A batch whose record did not reach the store is lost.
\* A record the sweep must settle keeps what lets the node act for the creator.
\* Without it the sweep presents nothing, the provider refuses every attempt,
\* and the object stays registered for ever.
INV_OwedAuthorized == (phase = "owed" /\ durable) => authority
====
