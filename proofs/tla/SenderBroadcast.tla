---- MODULE SenderBroadcast ----
\* The story: our node saves writes, and each saved write (a batch, a create,
\* an update, a delete) must announce its heads over gossip so peers that
\* follow its collection hear about it. Gossip has no retry, and a peer that
\* only follows gossip holds no durable marker on our node, so an announcement
\* our node never sends is never sent at all.
\*
\* An announcement first waits out a short coalescing window (a newer head of
\* the same document may replace it), then takes one of a few publish slots,
\* is signed, and is published. Signing is slow (about a millisecond with the
\* hybrid identity), so writes can be saved faster than they are announced.
\* The announcements waiting to be published are the pending set, and it has
\* a byte budget.
\*
\* Who acts: a client asking for a write, the write waiting for room and then
\* being saved, the client's query timeout passing, the coalescing window
\* ending, an announcement taking a slot, being signed and being published,
\* the network getting stuck and recovering, and our node noticing that
\* nothing was published for a whole deadline.
\*
\* What must never happen: a client is told its write failed although it was
\* saved (#4804); a saved write's announcement is forgotten (neither pending,
\* nor published, nor reported to the application as dropped); an
\* announcement is dropped although publishing works, just because many are
\* ahead of it (#4804); the pending set grows past its budget by more than
\* the writes running at once; more announcements are signed than can be
\* published at once, which is how one lane spent 80 seconds signing 72,000
\* of them and published almost none; a publish slot is held through a
\* coalescing window, which capped gossip near 128 writes a second; the task
\* handles our node keeps for this work grow with the writes waiting, so
\* every new task scans them all (#1099).
\* What must always happen: every write asked for ends refused before it was
\* saved, published, or reported.
\*
\* The rules: a write waits for room in the pending set before it is saved,
\* and nothing about its announcement waits on the client's time after that
\* (#4804). The window runs without a slot, and the slot is held only to sign
\* and publish. An announcement is dropped only when nothing was published
\* for a whole deadline, or when its own publish fails (#3940: topics full, a
\* transport error, one topic of two); it is then counted and reported as the
\* node event `p2p-broadcast-dropped`. Every announcement runs on one lane task, never a
\* task of its own, and is signed off that lane.
\*
\* What "stuck" means in the code: only that no publish finished for a whole
\* deadline. A healthy network can get there when something other than a
\* publish fills that gap: a long searchable-encryption artifact push, tasks
\* started through `spawn_or_run_non_authoritative_broadcast` holding the
\* publish slots, a coalescing window longer than the configured deadline, or
\* announcements that all end without a publish (NoSubscribers). The effect is
\* the one modelled here: writes stop waiting until a publish finishes. The
\* code also ends a wait when the coordinator shuts down, which is not
\* modelled.
\*
\* Code it models:
\*   crates/database/p2p/src/sync/coordinator/mod.rs  room_to_announce  (the wait for room before the write is saved)
\*   crates/database/db/src/merge/broadcast_mutator/mod.rs  create_as, create_many_as, update_as, update_if_unchanged_as, delete_as  (which wait first, through room_for and room_for_named, except for a `@dagless` collection: nothing to announce)
\*   crates/database/db/src/merge/broadcast_mutator/batch.rs  run, commit  (which wait first; commit only when something is pending)
\*   crates/database/db/src/txn/registry/lifecycle.rs  gated_unless_kept  (an explicit transaction commit waits first, on its caller side, only when its writes left something to announce, which a statement rolled back does not; a write that has registered nothing yet, on its way to the transaction or running, is not seen)
\*   crates/database/db/src/definition/patch/mod.rs  patch_collection, and collection/ops/version.rs  set_active_collection_version_as, and backup/car_import/state.rs  activate_unserved  (which may rewrite chunks, and wait first)
\*   crates/database/db/src/merge/merge_handler/  composite.rs, collection.rs, batch.rs, dispatch.rs  (a merge that replaces a late chunk: it waits between attempts, never inside its transaction, so its first attempt may pass the budget)
\*   crates/database/p2p/src/sync/coordinator/broadcast_room.rs  BroadcastRoom::wait_for_room, BroadcastRoom::take, BroadcastRoom::progressed  (the pending set's byte budget, and the notice that publishing is stuck)
\*   crates/database/p2p/src/sync/coordinator/mod.rs  spawn_non_authoritative_broadcast_task  (taking room, once saved)
\*   crates/database/p2p/src/sync/coordinator/broadcast_room.rs  BroadcastRoom::run, Work, lane  (the one lane task, holding the room on Work)
\*   crates/database/p2p/src/sync/coordinator/broadcast.rs  broadcast_local_update_with_creator, publish_signed  (the slot after the window, then the signature, then the publish)
\*   crates/database/p2p/src/sync/coordinator/mod.rs  publish_slot  (the publish slots, given up only when nothing is published)
\*   crates/database/db/src/merge/broadcast_mutator/broadcast.rs  spawn_gossip_or_report, broadcast_with_creator  (the reports)
\* Room counts announcements here; the code counts their bytes, which the
\* same bound covers.
\* P2P public completions own the P2P error without new tasks or boxes:
\* crates/database/p2p/src/completion.rs Completion polls its same inner future and maps
\* only the failure. PincPeer::start in crates/surfaces/p2p-adapter/src/pinc_peer/peer.rs
\* wraps the existing endpoint task and forwards its task controls unchanged.
\* tracked_task.rs TrackedTask maps its same poll to Error::Edge; shutdown still
\* classifies the typed EdgeError::Panicked. Dropping edge::Task itself detaches;
\* TrackedTask still sets its existing stop Event on drop and on abort.
\* network.rs Network::timeout and coordinator/mod.rs broadcast admission retain
\* their Elapsed leaf inside the P2P error. Every old timeout classifier stays.
\* Unused rt::join_next wrappers are removed. The wasm Task::join retains
\* its nuclei-compatible completion contract.
\* ProcessQueue::try_acquire in sync/queue.rs returns ProcessClaim::Owned or
\* Busy: neither outcome is a failure. Busy holds the same owner's Event; the
\* join path awaits it and rechecks as before. Event-lane receives retain both
\* Empty and Disconnected channel causes in Error::EventReceive. Queue order,
\* turn counts, deadlines, guards, retries and wakeups remain unchanged.
\* Behaviour subscription, publication and unsent-response wrappers retain
\* private leaf helpers so existing wire classifiers keep their exact causes.
\* Kademlia, PK validation, KMS construction and MessageHandler wrap the same
\* cause or existing message. Gossip decoding retains the final postcard cause,
\* with the same fallback order and Display. No network operation moves.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Writes,           \* the writes clients ask for, each announced once
  Room,             \* how many announcements fill the pending set
  Slots,            \* how many publishes may run at once
  Running,          \* how many writes our node runs at once
  WaitBeforeSave,   \* TRUE: a write waits for room before it is saved
  DropWhenStuck,    \* TRUE: only a stuck network drops; FALSE: a long wait does
  SignWithSlot,     \* TRUE: an announcement is signed once it holds a slot
  Shed,             \* TRUE: a full pending set drops the work at once
  ReportExpiry,     \* TRUE: an announcement given up on is reported
  ReportPublishFailure, \* TRUE: a publish that fails is reported
  SlotAfterWindow,  \* TRUE: the slot is taken after the window, not before
  BoundRoom,        \* TRUE: a write waits for room in the pending set
  OneLane           \* TRUE: pending work runs on one lane task, not one task each

\* There is something to write.
ASSUME Writes # {}
\* The pending set and the slots each hold at least one, and a write can run.
ASSUME Room \in Nat /\ Room >= 1 /\ Slots \in Nat /\ Slots >= 1 /\ Running \in Nat /\ Running >= 1
\* The guards are each on or off.
ASSUME {WaitBeforeSave, DropWhenStuck, SignWithSlot, Shed, ReportExpiry,
        ReportPublishFailure, SlotAfterWindow, BoundRoom, OneLane} \subseteq BOOLEAN

\* Where one write is.
Phases == {
  "none",         \* not asked for yet
  "roomwait",     \* asked for, not saved, waiting for room in the pending set
  "saving",       \* it passed the wait and is being saved
  "savedwait",    \* saved, and its client still waits for room (the bug)
  "window",       \* pending, in its coalescing window, holding no slot
  "slotwait",     \* pending, its window over, waiting for a slot
  "signedwait",   \* pending, already signed, waiting for a slot (the bug)
  "slotwindow",   \* pending, holding a slot through its window (the bug)
  "signing",      \* pending, holding a slot, being signed
  "publishing",   \* pending, signed, holding a slot, publishing
  "published",    \* announced over gossip
  "reported",     \* dropped, and reported as a node event
  "failed",       \* its publish failed, and that is reported as a node event
  "lost",         \* saved, its announcement dropped and never reported
  "refused"       \* its client's query timed out and it was not saved
}

VARIABLES
  phase,    \* [Writes -> Phases] where each write is
  told,     \* [Writes -> {"nothing", "saved", "failed"}] what its client heard
  network,  \* "fresh", "stuck" or "recovered": it gets stuck at most once
  noticed   \* TRUE: nothing was published for a whole deadline, and we know it

\* Every variable, for stuttering steps.
vars == <<phase, told, network, noticed>>

\* The writes whose announcement takes room in the pending set.
Pending == {w \in Writes :
  phase[w] \in {"window", "slotwait", "signedwait", "slotwindow", "signing", "publishing"}}

\* The writes whose announcement holds a publish slot.
Slotted == {w \in Writes : phase[w] \in {"slotwindow", "signing", "publishing"}}

\* The announcements that are signed, or being signed, and not published yet.
Signed == {w \in Writes : phase[w] \in {"signedwait", "signing", "publishing"}}

\* The writes our node is running right now.
Active == {w \in Writes : phase[w] \in {"roomwait", "saving", "savedwait"}}

\* The pending set has no room left.
RoomFull == Cardinality(Pending) >= Room

\* Every slot is taken.
SlotsFull == Cardinality(Slotted) >= Slots

\* The task handles our node keeps for pending work: the one lane, or one
\* per pending write when each runs as its own task.
Tasks == IF OneLane THEN 1 ELSE Cardinality(Pending)

\* What an announcement our node gives up on becomes.
GivenUp == IF ReportExpiry THEN "reported" ELSE "lost"

\* What an announcement whose publish fails becomes.
PublishFailed == IF ReportPublishFailure THEN "failed" ELSE "lost"

\* Where an announcement with room starts: its window with no slot, or, with
\* the slot taken too early, its window holding one.
Started == IF SlotAfterWindow THEN "window" ELSE "slotwindow"

\* May our node give up on an announcement that waits? The rule: only once it
\* noticed that nothing gets published. The bug: any long wait is enough.
MayGiveUp == ~DropWhenStuck \/ noticed

\* Every variable holds a value it may hold.
TypeOK ==
  \* Each write is in one known phase.
  /\ phase \in [Writes -> Phases]
  \* Each client heard nothing yet, a success or a failure.
  /\ told \in [Writes -> {"nothing", "saved", "failed"}]
  \* The network is in one known state.
  /\ network \in {"fresh", "stuck", "recovered"}
  \* The notice is there or not.
  /\ noticed \in BOOLEAN

\* Nothing was asked for, and the network works.
Init ==
  \* No write yet.
  /\ phase = [w \in Writes |-> "none"]
  \* No client heard anything.
  /\ told = [w \in Writes |-> "nothing"]
  \* The network never got stuck.
  /\ network = "fresh"
  \* So there is nothing to notice.
  /\ noticed = FALSE

\* Write w moves to phase p, and nothing else changes.
Move(w, p) ==
  \* Its phase changes.
  /\ phase' = [phase EXCEPT ![w] = p]
  \* No client hears anything, and the network is as it was.
  /\ UNCHANGED <<told, network, noticed>>

\* A client asks for write w. The rule makes it wait for room first; the bug
\* saves it at once and makes its client wait afterwards.
Ask(w) ==
  \* It was not asked for before.
  /\ phase[w] = "none"
  \* Our node has a worker free for it.
  /\ Cardinality(Active) < Running
  \* Wait first, or save first.
  /\ Move(w, IF WaitBeforeSave THEN "roomwait" ELSE "savedwait")

\* A waiting write finds room, or finds that nothing gets published and so
\* that waiting is no use: it goes on to be saved.
PassWait(w) ==
  \* It waits for room, unsaved.
  /\ phase[w] = "roomwait"
  \* There is room, nothing bounds the set, or publishing is stuck.
  /\ (~BoundRoom \/ ~RoomFull \/ noticed)
  \* It is being saved.
  /\ Move(w, "saving")

\* Write w is saved, and its client is told so. Its announcement takes room
\* at once, even a little past the budget; only when the set is full and
\* publishing is stuck is it given up.
Save(w) ==
  \* It is being saved.
  /\ phase[w] = "saving"
  \* A slot taken too early must be free.
  /\ (SlotAfterWindow \/ ~SlotsFull)
  \* The shedding variant drops it in silence when the set is full; the rule
  \* gives it up only when publishing is stuck too.
  /\ phase' = [phase EXCEPT ![w] =
       IF RoomFull /\ Shed THEN "lost"
       ELSE IF RoomFull /\ noticed THEN GivenUp
       ELSE Started]
  \* Its client hears that it was saved.
  /\ told' = [told EXCEPT ![w] = "saved"]
  \* The network is as it was.
  /\ UNCHANGED <<network, noticed>>

\* The bug: a write already saved gets its room, and only now does its client
\* hear about it.
LateRoom(w) ==
  \* It was saved and its client still waits.
  /\ phase[w] = "savedwait"
  \* There is room.
  /\ ~RoomFull
  \* Its announcement starts.
  /\ phase' = [phase EXCEPT ![w] = Started]
  \* Its client hears that it was saved.
  /\ told' = [told EXCEPT ![w] = "saved"]
  \* The network is as it was.
  /\ UNCHANGED <<network, noticed>>

\* The client's query timeout passes while its write still runs. A write not
\* saved yet is never saved. One saved already stays saved, but its client
\* hears a failure, and its announcement goes with the abandoned request.
QueryTimeout(w) ==
  \* The write still runs.
  /\ phase[w] \in {"roomwait", "saving", "savedwait"}
  \* Unsaved, it is refused; saved, its announcement is forgotten.
  /\ phase' = [phase EXCEPT ![w] = IF phase[w] = "savedwait" THEN "lost" ELSE "refused"]
  \* Its client hears that it failed.
  /\ told' = [told EXCEPT ![w] = "failed"]
  \* The network is as it was.
  /\ UNCHANGED <<network, noticed>>

\* The coalescing window ends; the announcement now needs a slot. The bug
\* signs it here, however many are signed and waiting already.
EndWindow(w) ==
  \* It is in its window without a slot.
  /\ phase[w] = "window"
  \* It waits for a slot, unsigned or signed.
  /\ Move(w, IF SignWithSlot THEN "slotwait" ELSE "signedwait")

\* The window ends for an announcement that already holds a slot (the bug).
EndSlotWindow(w) ==
  \* It holds a slot through its window.
  /\ phase[w] = "slotwindow"
  \* It is signed next.
  /\ Move(w, "signing")

\* An announcement whose window ended takes a free slot.
AcquireSlot(w) ==
  \* It waits for a slot.
  /\ phase[w] \in {"slotwait", "signedwait"}
  \* A slot is free.
  /\ ~SlotsFull
  \* It is signed next, unless it was already.
  /\ Move(w, IF phase[w] = "slotwait" THEN "signing" ELSE "publishing")

\* An announcement holding a slot is signed.
Sign(w) ==
  \* It is being signed.
  /\ phase[w] = "signing"
  \* It publishes.
  /\ Move(w, "publishing")

\* Our node gives up on an announcement that waits for a slot.
ExpireSlot(w) ==
  \* It waits for a slot.
  /\ phase[w] \in {"slotwait", "signedwait"}
  \* Every slot is still taken.
  /\ SlotsFull
  \* The rule allows giving up now.
  /\ MayGiveUp
  \* It is reported, or forgotten by the broken variant.
  /\ Move(w, GivenUp)

\* A publish finishes; its slot and its room free, and our node knows again
\* that publishing works.
Publish(w) ==
  \* It is publishing.
  /\ phase[w] = "publishing"
  \* A stuck network finishes nothing.
  /\ network # "stuck"
  \* Its announcement went out.
  /\ phase' = [phase EXCEPT ![w] = "published"]
  \* Something was published, so the notice goes.
  /\ noticed' = FALSE
  \* No client waits for this, and the network is as it was.
  /\ UNCHANGED <<told, network>>

\* A publish fails (topics full, a transport error, one topic of two); its slot
\* and its room free. It finished, so our node knows that publishing moves on.
FailPublish(w) ==
  \* It is publishing.
  /\ phase[w] = "publishing"
  \* It did not go out: reported, or forgotten by the broken variant.
  /\ phase' = [phase EXCEPT ![w] = PublishFailed]
  \* A publish finished, so the notice goes.
  /\ noticed' = FALSE
  \* No client waits for this, and the network is as it was.
  /\ UNCHANGED <<told, network>>

\* The network gets stuck: no publish finishes any more.
GetStuck ==
  \* It happens once at most.
  /\ network = "fresh"
  \* Now it is stuck.
  /\ network' = "stuck"
  \* Nothing else changes.
  /\ UNCHANGED <<phase, told, noticed>>

\* The network works again.
Recover ==
  \* It was stuck.
  /\ network = "stuck"
  \* Now it is not.
  /\ network' = "recovered"
  \* Nothing else changes.
  /\ UNCHANGED <<phase, told, noticed>>

\* A whole deadline passed with announcements waiting and none published:
\* our node notices that publishing is stuck. With the network working,
\* publishes keep finishing, so no such deadline passes.
Notice ==
  \* It did not know yet.
  /\ ~noticed
  \* Nothing gets published.
  /\ network = "stuck"
  \* And something waits to be.
  /\ Pending # {}
  \* Now it knows.
  /\ noticed' = TRUE
  \* Nothing else changes.
  /\ UNCHANGED <<phase, told, network>>

\* Every write settled: the run is over.
Done ==
  \* No write is still to come or in flight.
  /\ \A w \in Writes : phase[w] \in {"published", "reported", "failed", "lost", "refused"}
  \* And it stays that way.
  /\ UNCHANGED vars

\* One step: some actor acts, or the run is over.
Next ==
  \* A write's step, whichever write.
  \/ \E w \in Writes :
       \/ Ask(w) \/ PassWait(w) \/ Save(w) \/ LateRoom(w) \/ QueryTimeout(w)
       \/ EndWindow(w) \/ EndSlotWindow(w) \/ AcquireSlot(w) \/ Sign(w)
       \/ ExpireSlot(w) \/ Publish(w) \/ FailPublish(w)
  \* The network's steps, and our node noticing.
  \/ GetStuck \/ Recover \/ Notice
  \* Or the run is over.
  \/ Done

\* What keeps happening: clients ask, free room and free slots get taken,
\* windows end, signatures and publishes finish, a stuck network recovers.
\* No timeout and no giving up has to happen, so those have no fairness.
Fairness ==
  \* The network does not stay stuck for good.
  /\ WF_vars(Recover)
  \* And for every write:
  /\ \A w \in Writes :
    \* It is asked for once a worker stays free.
    /\ WF_vars(Ask(w))
    \* It passes the wait once there is room again and again.
    /\ SF_vars(PassWait(w))
    \* It is saved.
    /\ SF_vars(Save(w))
    \* The buggy order gets its room too.
    /\ SF_vars(LateRoom(w))
    \* Its coalescing window ends.
    /\ WF_vars(EndWindow(w))
    \* So does one held with a slot.
    /\ WF_vars(EndSlotWindow(w))
    \* It takes a slot that frees again and again: the slots' queue is fair.
    /\ SF_vars(AcquireSlot(w))
    \* Its signature is made.
    /\ WF_vars(Sign(w))
    \* Its publish finishes.
    /\ WF_vars(Publish(w))

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* The writes that are saved.
Saved == {w \in Writes : phase[w] \notin {"none", "roomwait", "saving", "refused"}}

\* Invariant: a client told that its write failed has an unsaved write.
INV_FailedMeansUnsaved == \A w \in Writes : told[w] = "failed" => w \notin Saved

\* Invariant: no saved write's announcement is forgotten.
INV_CommittedIsOwnedOrReported == \A w \in Writes : phase[w] # "lost"

\* Invariant: while the network never got stuck, no announcement is given up on
\* while it waits. One whose own publish failed is "failed", not "reported".
INV_DropMeansStuck == \A w \in Writes : phase[w] = "reported" => network # "fresh"

\* Invariant: the pending set passes its budget by less than the writes that
\* run at once, which each found room before they were saved.
INV_PendingBounded == Cardinality(Pending) <= Room + Running - 1

\* Invariant: no more announcements are signed than can be published at once.
INV_SignedIsPublishable == Cardinality(Signed) <= Slots

\* Invariant: no announcement holds a publish slot through its window.
INV_WindowHoldsNoSlot == \A w \in Writes : phase[w] # "slotwindow"

\* Invariant: however many writes are pending, our node keeps one task
\* handle for them.
INV_TasksBounded == Tasks <= 1

\* Liveness: every write is refused before it is saved, or it is eventually
\* published or reported.
LIVE_AllSettled ==
  \A w \in Writes : <>(phase[w] \in {"published", "reported", "failed", "refused"})
====
