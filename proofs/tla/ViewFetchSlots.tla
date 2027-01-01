---- MODULE ViewFetchSlots ----
\* THE STORY. A large version of a view arrives as a header alone: the node
\* then fetches its outputs, a page at a time. At most Slots fetches run at
\* once, so that their replies fit in memory. Some senders never answer: they
\* push headers, take the fetch and keep it waiting. One such sender must not
\* keep the versions of the others out, so a fetch also takes one of its
\* sender's own few places, its share, and it takes that place first, before
\* it asks for one of the slots everybody shares.
\*
\* WHO ACTS. The honest sender's versions and the staller's versions, each
\* asking for its sender's share, then for a slot, then running. An honest
\* fetch ends and gives both back. A staller's fetch never ends: in the code
\* it ends after a deadline and asks again, so holding on for ever is the
\* worst it can do.
\*
\* WHAT MUST NEVER HAPPEN. One sender holds more slots than its share; a slot
\* is held by a fetch that is not running; an honest version waits for ever.
\*
\* WHAT IT DOES NOT PROMISE. Several stallers together can still hold every
\* slot. In the code two senders can also land on one share, by the hash of
\* their peer IDs; they then count as one sender here.
\*
\* RUST CORRESPONDENCE. crates/surfaces/p2p-adapter/src/view_push/intake.rs
\* PushIntake::fetch and PushIntake::turn, which reads only the version's
\* sender while it waits (TakeShare, TakeSlot, Finish); MAX_ACTIVE_FETCHES is
\* Slots and MAX_SENDER_FETCHES is Share, in
\* crates/surfaces/p2p-adapter/src/view_push/slots.rs FetchSlots.
EXTENDS Integers, FiniteSets

\* The honest sender's versions, and the staller's.
CONSTANTS Honest, Stalled
\* How many fetches run at once on the node.
CONSTANTS Slots
\* How many of them one sender's versions may be.
CONSTANTS Share
\* TRUE (correct): a sender is held to its share. FALSE is the bug: only the
\* node's slots limit it.
CONSTANTS Shared
\* TRUE (correct): the share is taken before the slot. FALSE is the bug: a
\* fetch takes a slot and then waits, holding it, for its sender's share.
CONSTANTS ShareFirst

\* phase[v]: what version v's fetch does: "waiting" (holds nothing), "half"
\* (holds the first of the two and waits for the second), "running", "done".
VARIABLES phase

\* Every version.
Versions == Honest \cup Stalled
\* The versions of the sender of v.
SameSender(v) == IF v \in Honest THEN Honest ELSE Stalled
\* The versions that hold a slot: those running, and in the bug those that wait
\* for their share with a slot in hand.
HoldSlot == {v \in Versions : phase[v] = "running" \/ (~ShareFirst /\ phase[v] = "half")}
\* The versions of v's sender that hold a place of its share.
HoldShare(v) == {w \in SameSender(v) : phase[w] = "running" \/ (ShareFirst /\ phase[w] = "half")}

\* A slot is free.
SlotFree == Cardinality(HoldSlot) < Slots
\* The share of v's sender has a place free (in the bug, it always has).
ShareFree(v) == ~Shared \/ Cardinality(HoldShare(v)) < Share

\* v takes the first of the two: its sender's share, or in the bug a slot.
First(v) ==
  /\ phase[v] = "waiting"
  /\ IF ShareFirst THEN ShareFree(v) ELSE SlotFree
  /\ phase' = [phase EXCEPT ![v] = "half"]

\* v takes the second one and runs.
Second(v) ==
  /\ phase[v] = "half"
  /\ IF ShareFirst THEN SlotFree ELSE ShareFree(v)
  /\ phase' = [phase EXCEPT ![v] = "running"]

\* An honest fetch ends, and gives back its slot and its place in the share.
Finish(v) ==
  /\ v \in Honest
  /\ phase[v] = "running"
  /\ phase' = [phase EXCEPT ![v] = "done"]

\* At first every version waits.
Init == phase = [v \in Versions |-> "waiting"]
\* Any version takes any of its steps.
Next == \E v \in Versions : First(v) \/ Second(v) \/ Finish(v)
\* The honest versions take their steps whenever they can go on being taken or
\* come back again and again, as the queues for a place and a slot are served in order.
Spec == /\ Init /\ [][Next]_phase
        /\ \A v \in Honest : SF_phase(First(v)) /\ SF_phase(Second(v)) /\ WF_phase(Finish(v))

\* Every phase is one of the four.
TypeOK == phase \in [Versions -> {"waiting", "half", "running", "done"}]
\* No more fetches than slots.
SlotsBounded == Cardinality(HoldSlot) <= Slots
\* No sender holds more slots than its share.
OneSenderHeldToShare == \A v \in Versions : Cardinality(HoldSlot \cap SameSender(v)) <= Share
\* Every honest version is fetched in the end, whatever the staller holds.
HonestFetched == \A v \in Honest : <>(phase[v] = "done")
====
