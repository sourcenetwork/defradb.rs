---- MODULE AddViewAcpCleanup ----
\* An AddView registers its views' objects at an external ACP provider before
\* the commit that defines the views. A request that gives up must take back
\* what it registered. It must not take back an object a committed view
\* depends on: an identical AddView from the same creator (the twin) may have
\* committed meanwhile and adopted the object. It must take back nothing, and
\* fail no refresh action, while it does not know whether its own commit
\* landed. A provider that registers the first object and refuses the second
\* has still registered the first, and the request undoes it.
\* This models DbTransactionRegistry::add_view_collections,
\* abandon_view_acp_registrations and may_have_committed in
\* crates/database/db/src/txn/registry/views.rs, and
\* OwedAcpRegistration::run_keeping_prefix in crates/database/db/src/txn/mod.rs.
\* The code reads the catalog and then unregisters, in two steps. A twin that
\* commits between the two still loses its object: TwinAfterRead plants that
\* twin, and the KnownGap run shows the loss. After an unknown commit that did
\* not land, the objects stay registered and the action stays in progress.
CONSTANTS TrackPrefix, KeepOnUnknown, CheckCatalog, TwinAfterRead \* Three guards and the known gap's switch.
Objects == {"first", "second"} \* One provider object per view of the request.
VARIABLES phase, outcome, reg, mine, needed, seen, undone, actionFailed \* The request, the provider, the catalog and what cleanup did.
vars == <<phase, outcome, reg, mine, needed, seen, undone, actionFailed>> \* These are all the tracked values.
Init == \* Nothing is registered and no view is defined.
  /\ phase = "start" /\ outcome = "none" \* The request has not registered or committed yet.
  /\ reg = [o \in Objects |-> FALSE] \* The provider holds none of the objects.
  /\ mine = {} /\ needed = {} /\ seen = {} \* The request owns nothing, no committed view needs anything, no catalog was read.
  /\ undone = {} /\ actionFailed = FALSE \* Cleanup has unregistered nothing and failed no action.
RegisterAll == \* The provider registers every object of the request.
  /\ phase = "start" /\ phase' = "registered" \* Registration runs once, before the commit.
  /\ reg' = [o \in Objects |-> TRUE] /\ mine' = Objects \* The provider holds both objects and the request records both as its own.
  /\ UNCHANGED <<outcome, needed, seen, undone, actionFailed>> \* Registering defines no view and cleans nothing.
RegisterPartial == \* The provider registers the first object and refuses the second.
  /\ phase = "start" /\ phase' = "ended" /\ outcome' = "failed" \* The refusal ends the request with a known failure.
  /\ reg' = [reg EXCEPT !["first"] = TRUE] \* The first object is registered at the provider all the same.
  /\ mine' = IF TrackPrefix THEN {"first"} ELSE {} \* The forgotten-prefix bug records nothing for a registration that failed part way.
  /\ UNCHANGED <<needed, seen, undone, actionFailed>> \* No view was defined and cleanup has not run.
TwinCommit == \* An identical AddView from the same creator commits its views.
  /\ needed = {} \* The views are not defined yet.
  /\ \/ phase \in {"registered", "ended"} \* The twin commits while this request waits, or after it gave up and before it reads the catalog.
     \/ phase = "read" /\ TwinAfterRead \* The known gap: the twin commits after this request read the catalog.
  /\ reg' = [o \in Objects |-> TRUE] \* The twin finds or makes each registration and takes it as settled.
  /\ needed' = Objects \* Its committed views depend on both objects from now on.
  /\ UNCHANGED <<phase, outcome, mine, seen, undone, actionFailed>> \* The twin changes nothing this request remembers.
CommitOk == \* This request's own commit lands and it learns so.
  /\ phase = "registered" /\ needed = {} \* Only a request whose views are still undefined can define them.
  /\ phase' = "done" /\ outcome' = "committed" /\ needed' = Objects \* The views are defined and depend on the objects. No cleanup follows.
  /\ UNCHANGED <<reg, mine, seen, undone, actionFailed>> \* Success takes nothing back.
CommitFail == \* The attempt ends with an error that says nothing was committed.
  /\ phase = "registered" /\ phase' = "ended" /\ outcome' = "failed" \* A build error or the twin's definition ends the request.
  /\ UNCHANGED <<reg, mine, needed, seen, undone, actionFailed>> \* A failed commit writes nothing.
CommitUnknownLanded == \* The commit lands and its answer is lost.
  /\ phase = "registered" /\ needed = {} \* The views were still undefined, so this commit defines them.
  /\ phase' = "ended" /\ outcome' = "unknown" /\ needed' = Objects \* The request cannot tell, but its views are committed.
  /\ UNCHANGED <<reg, mine, seen, undone, actionFailed>> \* The commit touches no registration.
CommitUnknownLost == \* The commit does not land and its answer is lost.
  /\ phase = "registered" /\ phase' = "ended" /\ outcome' = "unknown" \* The request sees the same error as when the commit landed.
  /\ UNCHANGED <<reg, mine, needed, seen, undone, actionFailed>> \* Nothing was written.
Keep == \* An unknown outcome ends the request with everything kept.
  /\ phase = "ended" /\ outcome = "unknown" /\ KeepOnUnknown \* The guard: the commit may have landed.
  /\ phase' = "done" \* The request returns its error and does no cleanup.
  /\ UNCHANGED <<outcome, reg, mine, needed, seen, undone, actionFailed>> \* No object is unregistered and no action is failed.
ReadCatalog == \* Cleanup reads which views are defined now.
  /\ phase = "ended" /\ (outcome = "failed" \/ ~KeepOnUnknown) \* The cleans-on-unknown bug comes here after a lost answer too.
  /\ phase' = "read" /\ seen' = needed \* It remembers the objects committed views depend on.
  /\ UNCHANGED <<outcome, reg, mine, needed, undone, actionFailed>> \* Reading changes nothing.
Undo == \* Cleanup unregisters the request's objects and fails its refresh action.
  /\ phase = "read" /\ phase' = "done" \* It runs once, after the catalog read.
  /\ undone' = IF CheckCatalog THEN mine \ seen ELSE mine \* The unchecked bug drops an object the catalog showed a committed view using.
  /\ reg' = [o \in Objects |-> reg[o] /\ o \notin undone'] \* The provider forgets exactly the dropped objects.
  /\ actionFailed' = TRUE \* The refresh action is recorded as failed.
  /\ UNCHANGED <<outcome, mine, needed, seen>> \* Cleanup defines and forgets no view.
Next == RegisterAll \/ RegisterPartial \/ TwinCommit \/ CommitOk \/ CommitFail \/ CommitUnknownLanded \/ CommitUnknownLost \/ Keep \/ ReadCatalog \/ Undo \/ UNCHANGED vars \* Any listed step, or waiting.
Spec == Init /\ [][Next]_vars \* Start empty and take only the listed steps.
\* Every object a committed view depends on stays registered.
INV_CommittedKeeps == \A o \in needed : reg[o] \* A defined view never loses its object.
\* A request that does not know its commit's outcome unregisters nothing and fails no action.
INV_UnknownUntouched == outcome = "unknown" => (undone = {} /\ ~actionFailed) \* The commit may have landed.
\* A request that failed for certain leaves no object registered that no committed view uses.
INV_NoOrphan == (phase = "done" /\ outcome = "failed") => \A o \in Objects : reg[o] => o \in needed \* What it registered is undone.
====
