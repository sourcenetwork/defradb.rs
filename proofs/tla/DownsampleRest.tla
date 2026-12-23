---------------------------- MODULE DownsampleRest ----------------------------
\* The story, in plain words.
\*
\* A database keeps its collections in one shared map, and a writer replaces
\* the whole map at once: a publication. Each publication moves the map's
\* epoch on and then rings a bell. The bell wakes every reader that armed a
\* wait on it before it rang, even one that has not started waiting yet; a
\* reader that arms after the ring waits for the next one.
\*
\* The downsample job keeps the `@downsample` views current, and has two
\* modes. At rest it arms a wait on the bell, then looks at the map: when no
\* collection declares a downsample interval it waits for the bell, and when
\* one does it goes live. Live, it races a 250 ms tick against update events
\* and refreshes the views; before each race it looks at the map again if the
\* epoch moved since its last look, and goes back to rest when no collection
\* downsamples any more. Updates may come faster than the tick, so the tick
\* may never fire.
\*
\* What must never happen:
\*   1. the job waits at rest while a collection downsamples and no ring is
\*      owed to it, so nothing will ever wake it - NoLostWake;
\*   2. a collection that keeps its interval is never picked up - PicksUp;
\*   3. once no collection downsamples, the job stays live for ever while
\*      updates keep coming - RestsAgain.
\*
\* The Rust code each guard models:
\*   ArmFirst  the wait is armed before the map is read
\*             (crates/database/db/src/downsample/task.rs DB::run_downsamples);
\*   Ring      every applied publication rings the bell
\*             (crates/database/db/src/collection/epoch.rs
\*             EpochedCollections::rcu, EpochedCollections::rcu_if_epoch);
\*   Recheck   a live loop looks at the map again whenever the epoch moved,
\*             not only when its tick fires
\*             (crates/database/db/src/downsample/task.rs
\*             DB::run_downsamples_live).
\* The bell is regolith's Notify: a Notified future takes the generation at
\* its creation and is ready once the generation moved
\* (regolith::sync::Notify::notified, Notify::notify_waiters).
\*
\* What the model leaves out: the map is one bit, whether some collection
\* declares an interval; what a refresh or an update does; a reload refused
\* by its epoch, which publishes nothing and rings nothing.
EXTENDS Integers \* Counters for epochs, rings and publications; -1 for "not yet".

CONSTANTS
    MaxPubs,  \* How many publications the writers make in all.
    ArmFirst, \* Guard: the job arms its wait before it reads the map.
    Ring,     \* Guard: a publication rings the bell.
    Recheck   \* Guard: a live loop rereads the map when the epoch moved.

VARIABLES
    ds,       \* Whether the current map has a collection that downsamples.
    epoch,    \* How many publications the map has had.
    pubs,     \* How many publications the writers made.
    owed,     \* A publication is stored and its ring has not sounded yet.
    gen,      \* How many times the bell has rung.
    pc,       \* Where the job is.
    armed,    \* The ring count the job's wait was armed at.
    seen,     \* What the job read of the map before it armed (no ArmFirst).
    checked,  \* The epoch the live loop last looked at; -1 for not yet.
    queued    \* Update events waiting for the job: 0 or 1.

vars == <<ds, epoch, pubs, owed, gen, pc, armed, seen, checked, queued>> \* All of the state.

\* The live loop's places: "top" before the look, "race" waiting on tick or event.
Live == {"top", "race"}

\* Every variable stays in its range.
TypeOK ==
    /\ ds \in BOOLEAN \* One bit of map.
    /\ epoch \in 0..MaxPubs \* Never more epochs than publications.
    /\ pubs \in 0..MaxPubs \* The writers stop after MaxPubs.
    /\ owed \in BOOLEAN \* At most one ring outstanding.
    /\ gen \in 0..MaxPubs \* Never more rings than publications.
    /\ pc \in {"rest", "look", "armlate", "wait", "top", "race"} \* The job's places.
    /\ armed \in 0..MaxPubs \* A ring count.
    /\ seen \in BOOLEAN \* A map bit.
    /\ checked \in -1..MaxPubs \* An epoch, or not yet.
    /\ queued \in 0..1 \* One update at most in the model.

\* No collection downsamples, nothing is published, the job starts at rest.
Init ==
    /\ ds = FALSE \* An idle node: no downsample collection.
    /\ epoch = 0 \* The first map.
    /\ pubs = 0 \* Nothing published yet.
    /\ owed = FALSE \* No ring outstanding.
    /\ gen = 0 \* The bell has not rung.
    /\ pc = "rest" \* The job starts its rest loop.
    /\ armed = 0 \* Not armed yet; overwritten before any wait.
    /\ seen = FALSE \* Nothing read yet.
    /\ checked = -1 \* No live look yet.
    /\ queued = 0 \* No update waiting.

\* A writer stores a new map in which some collection downsamples or none
\* does; the ring follows as a separate step, as notify_waiters follows the
\* swap in the code. Without Ring, no ring is owed at all.
Store(d) ==
    /\ ~owed \* One publication at a time.
    /\ pubs < MaxPubs \* The writers make finitely many.
    /\ ds' = d \* The map now has, or lacks, a downsample collection.
    /\ epoch' = epoch + 1 \* Every applied publication moves the epoch.
    /\ pubs' = pubs + 1 \* One more publication made.
    /\ owed' = Ring \* The ring is owed only when publications ring.
    /\ UNCHANGED <<gen, pc, armed, seen, checked, queued>> \* The job does not move.

\* The bell rings for the stored publication.
Sound ==
    /\ owed \* A stored publication has not rung yet.
    /\ gen' = gen + 1 \* Every armed wait from before now is ready.
    /\ owed' = FALSE \* Rung.
    /\ UNCHANGED <<ds, epoch, pubs, pc, armed, seen, checked, queued>> \* Only the bell moves.

\* An update event arrives for the job's subscription.
Arrive ==
    /\ queued = 0 \* One at a time in the model.
    /\ queued' = 1 \* It waits for the job.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, pc, armed, seen, checked>> \* Nothing else changes.

\* The job begins a rest pass: with ArmFirst it arms the wait and then
\* reads the map; without, it reads the map first and arms after.
RestStart ==
    /\ pc = "rest" \* At the top of the rest loop.
    /\ IF ArmFirst
          THEN /\ armed' = gen \* collections.changed(): the wait takes the ring count now.
               /\ pc' = "look" \* Then the read.
               /\ UNCHANGED seen \* Nothing read yet.
          ELSE /\ seen' = ds \* has_downsample_collections() before the wait exists.
               /\ pc' = "armlate" \* The wait is armed next.
               /\ UNCHANGED armed \* Not armed yet.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, checked, queued>> \* The map and the bell are the writers'.

\* With ArmFirst: the job reads the map; it goes live if some collection
\* downsamples, and waits on its armed bell otherwise.
Look ==
    /\ pc = "look" \* Armed, about to read.
    /\ pc' = IF ds THEN "top" ELSE "wait" \* has_downsample_collections().
    /\ checked' = -1 \* A live loop starts with no look of its own.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, armed, seen, queued>> \* Only the job moves.

\* Without ArmFirst: the job arms the wait after its read and acts on what it
\* read, which may be stale by now.
ArmLate ==
    /\ pc = "armlate" \* Read, about to arm.
    /\ armed' = gen \* The wait takes the ring count now, after any ring that came meanwhile.
    /\ pc' = IF seen THEN "top" ELSE "wait" \* Acts on the earlier read.
    /\ checked' = -1 \* A live loop starts with no look of its own.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, seen, queued>> \* Only the job moves.

\* A waiting job wakes once the bell rang after it armed.
Wake ==
    /\ pc = "wait" \* changed.await.
    /\ gen # armed \* A ring came after the wait was armed.
    /\ pc' = "rest" \* Back to the top of the rest loop.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, armed, seen, checked, queued>> \* Only the job moves.

\* The top of a live loop: with Recheck, a moved epoch means the job reads
\* the map again and returns to rest when nothing downsamples.
Top ==
    /\ pc = "top" \* Before the race.
    /\ IF Recheck /\ checked # epoch
          THEN /\ checked' = epoch \* The epoch this look covers, read before the map.
               /\ pc' = IF ds THEN "race" ELSE "rest" \* Return so the caller rests.
          ELSE /\ pc' = "race" \* Nothing published since the last look.
               /\ UNCHANGED checked \* Same look.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, armed, seen, queued>> \* Only the job moves.

\* The tick wins the race. Without Recheck, the tick is the only place the
\* job reads the map; with it, the next top does.
Tick ==
    /\ pc = "race" \* Racing tick against event.
    /\ pc' = IF Recheck \/ ds THEN "top" ELSE "rest" \* The refresh runs, or the job returns.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, armed, seen, checked, queued>> \* Only the job moves.

\* An update wins the race; the job processes it and loops.
Event ==
    /\ pc = "race" \* Racing tick against event.
    /\ queued = 1 \* An update is waiting.
    /\ queued' = 0 \* Taken.
    /\ pc' = "top" \* Processed; the next loop starts.
    /\ UNCHANGED <<ds, epoch, pubs, owed, gen, armed, seen, checked>> \* Only the job moves.

\* One step of a writer, the bell, the update stream or the job.
Next ==
    \/ \E d \in BOOLEAN : Store(d) \* A publication.
    \/ Sound \* Its ring.
    \/ Arrive \* An update.
    \/ RestStart \/ Look \/ ArmLate \/ Wake \* The rest loop.
    \/ Top \/ Tick \/ Event \* The live loop.

\* The job, the bell and the update stream are fair; the tick is not, since
\* updates may keep beating it; the writers may stop at any point.
Spec ==
    /\ Init \* Start idle.
    /\ [][Next]_vars \* Then any steps.
    /\ WF_vars(Sound) \* A stored publication rings.
    /\ WF_vars(Arrive) \* Updates keep coming.
    /\ WF_vars(RestStart) /\ WF_vars(Look) /\ WF_vars(ArmLate) /\ WF_vars(Wake) \* The rest loop runs.
    /\ WF_vars(Top) /\ WF_vars(Event) \* The live loop runs whenever it can without its tick.

\* A job waiting at rest while some collection downsamples is owed a wake:
\* the bell rang after it armed, or a ring is on its way.
NoLostWake == (pc = "wait" /\ ds) => (gen # armed \/ owed)

\* A collection that keeps declaring an interval is eventually served live.
PicksUp == (<>[]ds) => (<>[](pc \in Live))

\* Once no collection declares one any more, the job eventually rests for good.
RestsAgain == (<>[]~ds) => (<>[](pc \notin Live))
================================================================================
