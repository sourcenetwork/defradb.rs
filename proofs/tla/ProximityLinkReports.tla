---- MODULE ProximityLinkReports ----
\* The story, in plain words.
\*
\* A phone's radio (the host) tells a DefraDB node what it sees nearby:
\* "device d is in range, saying it is node p" or "device d is gone". Its
\* calls must return at once and are never refused, so the node keeps only
\* the latest report for each device, in a shared slot per device, and a
\* queue of the devices whose slot holds something new. The node's endpoint,
\* on its own thread, takes a device off the queue, empties its slot, and
\* applies what it found.
\*
\* The host writes the slot, and only if the slot was empty does it put the
\* device on the queue: a full slot already has its device on the queue, or
\* in the endpoint's hands about to be emptied, and the newer report rides
\* that. The endpoint empties a slot in one step (it takes the value out),
\* so a report written after it looked is never wiped unseen.
\*
\* A loss matters even once a newer report replaced it: a device the node
\* shut for lying stays shut until it is lost. So before writing "gone" the
\* host also sets the device's loss mark, and the endpoint, after emptying
\* the slot, takes the mark too and applies a loss when it was set.
\*
\* The mark goes up a moment before the "gone" lands in the slot, so the
\* endpoint can find a new mark beside an "in range" the host reported
\* before that loss. Every report carries a stamp, larger for a later one,
\* and so does the mark: an "in range" older than the mark beside it is
\* dropped, and the loss alone is applied. The "gone" still on its way
\* lands in the emptied slot and is applied on a later look. Until it, or
\* a report newer still, comes through, the endpoint remembers the loss's
\* stamp (its floor for the device), so an "in range" older than the loss
\* that reaches it on that later look is dropped too.
\*
\* What must never happen: once the host stops reporting, the endpoint ends
\* up with any other view of a device than the host's latest report
\* (LIVE_Converges); a loss the host reported is never applied, because a
\* newer report replaced it first (LIVE_LossSeen); the endpoint holds a
\* device in range on the strength of a report older than a loss it has
\* already applied (INV_NoStaleNear).
\*
\* One host thread makes every report here. The contract asks the host to
\* report each device one call at a time, in the order it learned them;
\* reports about different devices may overlap, but they touch different
\* slots and marks and share only the queue, which just orders them, and
\* the stamp counter, which still gives each device's reports rising
\* stamps. So one thread stands for any host that keeps the contract. A host that reports one device from two threads at once
\* is outside it: an older report could land after a newer one.
\*
\* The laws of one slot on its own (a run of reports, then a take, gives
\* the node the run's latest report and its losses) are proved for every
\* run in proofs/lean/ProximityLinkReports.lean; this model checks the
\* threads around the slot.
\*
\* Rust code modelled (crates/database/pinc/src/local_link/):
\*   | Action      | Code                                                      |
\*   |-------------|-----------------------------------------------------------|
\*   | Start       | local_link/host.rs LocalLinks::discovered and LocalLinks::lost       |
\*   | Mark        | local_link/host.rs LocalLinks::lost: losses.insert, with the stamp   |
\*   | Write       | local_link/host.rs LocalLinks::write: the slot insert, with the      |
\*   |             | stamp, which answers the slot's old value                 |
\*   | Push        | local_link/host.rs LocalLinks::write: sighted.push, then the wake    |
\*   |             | (the wake itself is ProximityLinkPause.tla's HostWake)    |
\*   | Take        | local_link/host.rs Shared::sightings: pop a device, remove its slot  |
\*   | Apply       | local_link/host.rs Shared::sightings: remove its loss mark, and drop |
\*   |             | a sighting stamped before it; then local_link/bridge.rs   |
\*   |             | Node::run_links: LinkTable::lost when the mark was set,   |
\*   |             | and the slot's report                                     |
\*
\* Guards, each turned off by one RED configuration:
\*   | PushGuard   | the host queues the device whenever its slot was empty,  |
\*   |             | not only on the device's first report                    |
\*   | TakeGuard   | the endpoint empties a slot as it reads it, not later    |
\*   | LossGuard   | a loss sets the device's mark before writing the slot    |
\*   | StampGuard  | a sighting stamped before the mark beside it is dropped  |
EXTENDS Naturals, Sequences

CONSTANTS Devices, Values, Reports, PushGuard, TakeGuard, LossGuard, StampGuard

ASSUME
  \* The host makes a bounded number of reports, "gone" is one of the
  \* values, and every guard is on or off.
  /\ Reports \in Nat
  /\ "gone" \in Values
  /\ \A g \in {PushGuard, TakeGuard, LossGuard, StampGuard} : g \in BOOLEAN

\* An empty slot, and a device the endpoint has never heard of.
Empty == "empty"

\* The host's step names: between reports, about to set a loss mark, about
\* to write the slot, about to queue the device.
Phases == {"idle", "mark", "write", "push"}

\* The stamps reports can carry; 0 stands for none (no mark, empty slot).
Stamps == 0..Reports

\* The larger of two stamps.
Max(a, b) == IF a > b THEN a ELSE b

VARIABLES
  last,     \* last[d]: the host's latest report for d, Empty for none yet
  slot,     \* slot[d]: the shared slot, Empty when the endpoint emptied it
  slotAt,   \* slotAt[d]: the stamp of the report in d's slot, 0 when empty
  mark,     \* mark[d]: the stamp of d's loss mark, 0 when it is not set
  queue,    \* the devices waiting for the endpoint, oldest first
  ever,     \* ever[d]: the host has reported d before (RED PushGuard only)
  hpc,      \* the host: its phase, and the device and value it reports
  epc,      \* the endpoint: <<>> when idle, or <<d, v>>: it took v from
            \* d's slot and has yet to take the mark and apply
  view,     \* view[d]: what the endpoint applied for d
  owed,     \* owed[d]: a loss the host reported that the endpoint has not
            \* applied since
  floor,    \* floor[d]: the stamp of a loss of d the endpoint applied
            \* before its "gone" or anything newer came through, 0 for none
  viewAt,   \* viewAt[d]: the stamp of the report behind view[d] (a ghost)
  lossAt,   \* lossAt[d]: the stamp of the latest loss of d the endpoint
            \* applied, 0 for none (a ghost)
  left      \* reports the host has still to make

vars == <<last, slot, slotAt, mark, queue, ever, hpc, epc, view, owed,
          floor, viewAt, lossAt, left>>

TypeOK ==
  \* Each variable stays in its range.
  /\ last \in [Devices -> Values \cup {Empty}]
  /\ slot \in [Devices -> Values \cup {Empty}]
  /\ slotAt \in [Devices -> Stamps]
  /\ mark \in [Devices -> Stamps]
  /\ ever \in [Devices -> BOOLEAN]
  /\ hpc \in [phase : Phases, d : Devices, v : Values, s : Stamps]
  /\ view \in [Devices -> Values \cup {Empty}]
  /\ owed \in [Devices -> BOOLEAN]
  /\ floor \in [Devices -> Stamps]
  /\ viewAt \in [Devices -> Stamps]
  /\ lossAt \in [Devices -> Stamps]
  /\ left \in 0..Reports

Init ==
  \* Nothing reported, marked, queued or applied.
  /\ last = [d \in Devices |-> Empty]
  /\ slot = [d \in Devices |-> Empty]
  /\ slotAt = [d \in Devices |-> 0]
  /\ mark = [d \in Devices |-> 0]
  /\ queue = <<>>
  /\ ever = [d \in Devices |-> FALSE]
  /\ hpc = [phase |-> "idle", d |-> CHOOSE d \in Devices : TRUE,
            v |-> CHOOSE v \in Values : TRUE, s |-> 0]
  /\ epc = <<>>
  /\ view = [d \in Devices |-> Empty]
  /\ owed = [d \in Devices |-> FALSE]
  /\ floor = [d \in Devices |-> 0]
  /\ viewAt = [d \in Devices |-> 0]
  /\ lossAt = [d \in Devices |-> 0]
  /\ left = Reports

Start(d, v) ==
  \* The host starts reporting v for d, stamped one more than the report
  \* before. A loss is owed from now on, and, with LossGuard, the host sets
  \* d's mark before it writes the slot.
  /\ hpc.phase = "idle" /\ left > 0
  /\ last' = [last EXCEPT ![d] = v]
  /\ owed' = IF v = "gone" THEN [owed EXCEPT ![d] = TRUE] ELSE owed
  /\ left' = left - 1
  /\ hpc' = [phase |-> IF v = "gone" /\ LossGuard THEN "mark" ELSE "write",
             d |-> d, v |-> v, s |-> Reports - left + 1]
  /\ UNCHANGED <<slot, slotAt, mark, queue, ever, epc, view, floor, viewAt, lossAt>>

Mark ==
  \* The host sets the loss mark of the device it is losing, with the
  \* loss's stamp.
  /\ hpc.phase = "mark"
  /\ mark' = [mark EXCEPT ![hpc.d] = hpc.s]
  /\ hpc' = [hpc EXCEPT !.phase = "write"]
  /\ UNCHANGED <<last, slot, slotAt, queue, ever, epc, view, owed, floor, viewAt,
                 lossAt, left>>

Write ==
  \* The host writes the slot and learns whether it was empty. If so (with
  \* PushGuard), or if the device was never reported before (without it),
  \* it goes on to queue the device.
  LET d == hpc.d IN
  /\ hpc.phase = "write"
  /\ slot' = [slot EXCEPT ![d] = hpc.v]
  /\ slotAt' = [slotAt EXCEPT ![d] = hpc.s]
  /\ ever' = [ever EXCEPT ![d] = TRUE]
  /\ hpc' = [hpc EXCEPT !.phase =
               IF (PushGuard /\ slot[d] = Empty) \/ (~PushGuard /\ ~ever[d])
                 THEN "push" ELSE "idle"]
  /\ UNCHANGED <<last, mark, queue, epc, view, owed, floor, viewAt, lossAt, left>>

Push ==
  \* The host puts the device it wrote on the queue.
  /\ hpc.phase = "push"
  /\ queue' = Append(queue, hpc.d)
  /\ hpc' = [hpc EXCEPT !.phase = "idle"]
  /\ UNCHANGED <<last, slot, slotAt, mark, ever, epc, view, owed, floor, viewAt,
                 lossAt, left>>

Take ==
  \* The endpoint takes the next device off the queue and its slot's value
  \* and stamp. With TakeGuard the slot is emptied as it is read; without
  \* it, only when the endpoint applies.
  /\ epc = <<>> /\ queue # <<>>
  /\ LET d == Head(queue) IN
       /\ queue' = Tail(queue)
       /\ epc' = <<d, slot[d], slotAt[d]>>
       /\ slot' = IF TakeGuard THEN [slot EXCEPT ![d] = Empty] ELSE slot
       /\ slotAt' = IF TakeGuard THEN [slotAt EXCEPT ![d] = 0] ELSE slotAt
  /\ UNCHANGED <<last, mark, ever, hpc, view, owed, floor, viewAt, lossAt, left>>

Apply ==
  \* The endpoint takes the device's loss mark, then applies: a loss when
  \* the mark was set or the value is "gone", and the value it took (none
  \* for a slot already emptied). With StampGuard an "in range" stamped
  \* before the mark, or before the device's floor, is dropped, and the
  \* floor is kept until a value at least as new as it comes through.
  \* Without TakeGuard it empties the slot only now, wiping whatever the
  \* host wrote since it read.
  LET d == epc[1]
      v == epc[2]
      at == epc[3]
      \* The newest loss of d the endpoint has applied or applies now and
      \* has not yet seen the "gone" of, or anything newer.
      low == Max(mark[d], floor[d])
      \* The slot held a sighting older than that loss.
      stale == StampGuard /\ v = "near" /\ at < low
      \* The loss this look applies, by stamp: the mark's, or the slot's own
      \* "gone", whichever is later; 0 for none.
      loss == Max(mark[d], IF v = "gone" THEN at ELSE 0)
  IN
  /\ epc # <<>>
  /\ mark' = [mark EXCEPT ![d] = 0]
  /\ owed' = IF mark[d] > 0 \/ v = "gone" THEN [owed EXCEPT ![d] = FALSE] ELSE owed
  /\ view' = CASE stale -> [view EXCEPT ![d] = "gone"]
                [] v = Empty -> view
                [] OTHER -> [view EXCEPT ![d] = v]
  /\ viewAt' = CASE stale -> [viewAt EXCEPT ![d] = mark[d]]
                  [] v = Empty -> viewAt
                  [] OTHER -> [viewAt EXCEPT ![d] = at]
  /\ lossAt' = [lossAt EXCEPT ![d] = Max(lossAt[d], loss)]
  /\ floor' = [floor EXCEPT ![d] = IF v # Empty /\ at >= low THEN 0 ELSE low]
  /\ slot' = IF TakeGuard THEN slot ELSE [slot EXCEPT ![d] = Empty]
  /\ slotAt' = IF TakeGuard THEN slotAt ELSE [slotAt EXCEPT ![d] = 0]
  /\ epc' = <<>>
  /\ UNCHANGED <<last, queue, ever, hpc, left>>

Next ==
  \* One step of the host or of the endpoint.
  \/ \E d \in Devices, v \in Values : Start(d, v)
  \/ Mark \/ Write \/ Push \/ Take \/ Apply

Spec ==
  \* Every step that can happen eventually does.
  /\ Init /\ [][Next]_vars
  /\ WF_vars(Mark) /\ WF_vars(Write) /\ WF_vars(Push)
  /\ WF_vars(Take) /\ WF_vars(Apply)

LIVE_Converges ==
  \* Eventually the endpoint's view of every device is the host's latest
  \* report, and stays so.
  <>[](\A d \in Devices : view[d] = last[d])

LIVE_LossSeen ==
  \* Every loss the host reports is eventually applied by the endpoint.
  \A d \in Devices : owed[d] ~> ~owed[d]

INV_NoStaleNear ==
  \* The endpoint never holds a device in range on a report the host made
  \* before a loss of that device the endpoint has already applied.
  \A d \in Devices : view[d] = "near" => viewAt[d] > lossAt[d]
====
