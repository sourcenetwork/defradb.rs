---- MODULE EmbeddedVeraDevices ----
\* The story, in plain words.
\*
\* A node runs a Vera node in its own process as one of several devices of
\* an account (vera-embedded HostedNode, crates/engine/vera-embedded/src/host.rs).
\* The node holds the host's list of the account's other devices: the keys
\* the host admits before the deployment's state lists them, and the
\* addresses it reaches each device at. Which devices count, approve a
\* term change and may hold the active role is the device list in the
\* deployment's finalized state, which only the account key changes
\* (HostedNode::device_request and administer); the node follows it by
\* itself and this model leaves it out. The host keeps a copy of its own
\* list with the device it records for the node (the slot's device),
\* because a switch and a restart start the next node from that record.
\* Three callers reach the node:
\*   * the host changes the list (HostedNode::set_devices). It asks for the
\*     slot, holds it, and asks Vera to take the new list
\*     (EmbeddedNode::set_devices). Vera takes it, refuses it, or does not
\*     answer. The call is bounded by the start deadline and dropped when a
\*     stop begins (HostedNode::unless_stopped), and its caller may drop it;
\*   * a switch (HostedNode::take_over, HostedNode::follow) holds the slot,
\*     works out the device it heads to from the device the slot records,
\*     and Vera restarts the node in place with the list the node holds. A
\*     switch may leave the slot empty, and a restart
\*     (HostedNode::complete_switch) then starts a node from the device the
\*     slot records, on the consensus address the first node bound;
\*   * the stop (HostedNode::stop) takes the node out of the slot.
\* The slot sits behind a reader-writer lock; each of the three writes it,
\* one at a time. Watches and read calls, which let go of the slot when a
\* writer asks, are EmbeddedVeraSwitch.tla's; this model leaves them out.
\*
\* What must never happen:
\*   1. while nobody writes the slot, it records another list than the
\*      node in it holds, so the next switch or restart starts the node
\*      with devices the host did not give it - INV_ListMatches;
\*   2. a node started again in place listens on another consensus address
\*      than the first, so the devices that dial it no longer reach it
\*      - INV_AddressStable;
\*   3. a change of the list never returns - LIVE_DevicesEnd;
\*   4. the stop never returns - LIVE_StopReturns.
\*
\* The Rust code each guard models:
\*   RecordsAccepted crates/engine/vera-embedded/src/host/devices.rs
\*                   HostedNode::set_devices, which records the new list in
\*                   the slot only once Vera took it;
\*   HeadsFromSlot   crates/engine/vera-embedded/src/host/switch.rs
\*                   HostedNode::switch, activated and following, which work
\*                   out the device a switch heads to from the slot's device,
\*                   not from the configuration the host first started with;
\*   Bounded         crates/engine/vera-embedded/src/host.rs
\*                   HostedNode::unless_stopped, which ends the change at the
\*                   start deadline and drops it once a stop begins;
\*   RebindsFirst    crates/engine/vera-embedded/src/host/restart.rs
\*                   HostedNode::start_again, which starts the node on the
\*                   consensus address the first node bound instead of on
\*                   port 0 again; HostedNode::consensus_addr reports the
\*                   address of the node in the slot.
\* Vera's own steps: vera-node:src/embedded/device_set.rs in vera.rs,
\* EmbeddedNode::set_devices (a refused list changes nothing; the node's
\* configuration takes the list last; the list in state decides for every
\* key it holds a record of), and EmbeddedNode::take_over and
\* follow, which start the node again with the list it holds then, on the
\* address the first start bound.
\* Regressions, each failing with its guard reverted:
\* crates/entry-points/defra-node/tests/embedded_vera/devices.rs
\* a_device_list_set_at_runtime_outlives_a_handover_and_its_return
\* (RecordsAccepted, HeadsFromSlot);
\* crates/engine/vera-embedded/src/host/tests.rs
\* a_stop_begun_under_a_device_change_drops_the_change (Bounded);
\* crates/entry-points/defra-node/tests/embedded_vera/device_rebind.rs
\* a_restart_after_a_failed_switch_binds_the_port_the_first_node_bound
\* (RebindsFirst).

CONSTANTS
  RecordsAccepted, \* TRUE: the slot records a list only once Vera took it
  HeadsFromSlot,   \* TRUE: a switch heads to a device built from the slot's
  Bounded,         \* TRUE: a change ends at the deadline or when a stop begins
  RebindsFirst     \* TRUE: a restart listens where the first node bound

\* The two lists: the one the node started with, and the one the host gives.
Lists == {"first", "given"}

VARIABLES
  slot,      \* whether the slot holds a node: "node" or "none"
  nodeList,  \* the list the node in the slot holds (Vera's configuration)
  slotList,  \* the list the slot's device records
  address,   \* the consensus address the node listens on: "first" or "other"
  writer,    \* who writes the slot: "none", "devices", "switch" or "stop"
  dv,        \* the change of the list: "idle", "asking", "holding",
             \* "accepted", "refused", "stuck" or "done"
  sw,        \* the switch: "idle", "holding" or "done"
  target,    \* the list of the device the switch heads to
  stopping,  \* TRUE once the stop began
  st         \* the stop: "idle", "asking", "holding" or "done"

vars == <<slot, nodeList, slotList, address, writer, dv, sw, target,
          stopping, st>> \* all

TypeOK ==
  /\ slot \in {"node", "none"}                                   \* a known slot
  /\ nodeList \in Lists                                          \* a known list
  /\ slotList \in Lists                                          \* a known list
  /\ address \in {"first", "other"}                              \* a known address
  /\ writer \in {"none", "devices", "switch", "stop"}            \* one writer at most
  /\ dv \in {"idle", "asking", "holding", "accepted", "refused",
             "stuck", "done"}                                    \* a known step
  /\ sw \in {"idle", "holding", "done"}                          \* a known step
  /\ target \in Lists                                            \* a known list
  /\ stopping \in BOOLEAN                                        \* a flag
  /\ st \in {"idle", "asking", "holding", "done"}                \* a known step

Init ==
  /\ slot = "node"          \* the first node is in the slot
  /\ nodeList = "first"     \* holding the list it started with
  /\ slotList = "first"     \* which the slot records
  /\ address = "first"      \* on the address it bound
  /\ writer = "none"        \* nobody writes the slot
  /\ dv = "idle"            \* the host has not changed the list
  /\ sw = "idle"            \* nor asked for a switch
  /\ target = "first"       \* no switch heads anywhere yet
  /\ stopping = FALSE       \* nobody stops the node
  /\ st = "idle"            \* the stop has not begun

\* A step of the change may run: the stop has not begun, or nothing checks.
MayAnswer == ~stopping \/ ~Bounded

\* ---- Changing the list ----

\* The host asks to change the list. A host that began stopping refuses it.
DevicesBegin ==
  /\ dv = "idle"                                          \* not asked yet
  /\ dv' = IF stopping THEN "done" ELSE "asking"          \* refused, or asks
  /\ UNCHANGED <<slot, nodeList, slotList, address, writer, sw, target,
                 stopping, st>>

\* It takes the slot once nobody writes it. An empty slot has no node to
\* ask: the call returns at once. Without RecordsAccepted the slot records
\* the new list before Vera answers.
DevicesAcquire ==
  /\ dv = "asking" /\ writer = "none"                     \* the slot is free
  /\ IF slot = "none"
       THEN dv' = "done" /\ UNCHANGED <<writer, slotList>> \* nothing runs
       ELSE /\ writer' = "devices"                        \* it writes now
            /\ dv' = "holding"                            \* and holds it
            /\ slotList' = IF RecordsAccepted THEN slotList ELSE "given"
  /\ UNCHANGED <<slot, nodeList, address, sw, target, stopping, st>>

\* Vera takes the list: the node admits the new devices and holds the list.
VeraAccepts ==
  /\ dv = "holding" /\ MayAnswer                          \* asked, still polled
  /\ nodeList' = "given"                                  \* the node holds it
  /\ dv' = "accepted"                                     \* and answers
  /\ UNCHANGED <<slot, slotList, address, writer, sw, target, stopping, st>>

\* Vera refuses the list (a device listed twice, the holder of the term
\* dropped, a node without switching): nothing changes.
VeraRefuses ==
  /\ dv = "holding" /\ MayAnswer                          \* asked, still polled
  /\ dv' = "refused"                                      \* it answers
  /\ UNCHANGED <<slot, nodeList, slotList, address, writer, sw, target,
                 stopping, st>>

\* Vera does not answer: only the deadline, a stop or the caller ends it.
VeraHangs ==
  /\ dv = "holding" /\ MayAnswer                          \* asked, still polled
  /\ dv' = "stuck"                                        \* it waits
  /\ UNCHANGED <<slot, nodeList, slotList, address, writer, sw, target,
                 stopping, st>>

\* The answer came: the slot records a list Vera took, and lets go.
DevicesRelease ==
  /\ dv \in {"accepted", "refused"}                       \* Vera answered
  /\ slotList' = IF dv = "accepted" THEN "given" ELSE slotList \* recorded
  /\ writer' = "none"                                     \* it lets go
  /\ dv' = "done"                                         \* and returns
  /\ UNCHANGED <<slot, nodeList, address, sw, target, stopping, st>>

\* The deadline passes, or a stop began: with Bounded the change is dropped
\* where it stands. Vera takes a list last, so a change dropped before it
\* answered leaves the node's list as it was.
DevicesCut ==
  /\ Bounded                                              \* the code bounds it
  /\ dv \in {"holding", "stuck"}                          \* no answer yet
  /\ writer' = "none"                                     \* it lets go
  /\ dv' = "done"                                         \* and returns
  /\ UNCHANGED <<slot, nodeList, slotList, address, sw, target, stopping, st>>

\* The caller drops the change before Vera answered.
DevicesDropped ==
  /\ dv \in {"holding", "stuck"}                          \* no answer yet
  /\ writer' = "none"                                     \* it lets go
  /\ dv' = "done"                                         \* the call is gone
  /\ UNCHANGED <<slot, nodeList, slotList, address, sw, target, stopping, st>>

\* ---- The switch, and the restart after one ----

\* The host asks for a switch, and it takes the slot once nobody writes it.
\* It heads to a device built from the slot's, which carries the slot's
\* list; without HeadsFromSlot, from the configuration the host first
\* started with.
SwitchAcquire ==
  /\ sw = "idle" /\ ~stopping /\ writer = "none" /\ slot = "node" \* free
  /\ writer' = "switch"                                   \* it writes now
  /\ target' = IF HeadsFromSlot THEN slotList ELSE "first" \* where it heads
  /\ sw' = "holding"                                      \* and holds it
  /\ UNCHANGED <<slot, nodeList, slotList, address, dv, stopping, st>>

\* Vera restarts the node in place with the list the node holds, on the
\* address it bound, and the slot records the device the switch headed to;
\* or the switch is refused and nothing changes; or the node stopped for
\* the switch and the next did not start, which leaves the slot empty with
\* the device the switch headed to.
SwitchEnds ==
  /\ sw = "holding"                                       \* it holds the slot
  /\ \/ slotList' = target /\ UNCHANGED slot              \* switched
     \/ UNCHANGED <<slot, slotList>>                      \* refused
     \/ slot' = "none" /\ slotList' = target              \* left no node
  /\ writer' = "none"                                     \* it lets go
  /\ sw' = "done"                                         \* and returns
  /\ UNCHANGED <<nodeList, address, dv, target, stopping, st>>

\* A switch left no node; the host starts one in its place, from the device
\* the slot records, so the node holds the slot's list. With RebindsFirst
\* it listens where the first node bound; without, it binds port 0 again.
Restart ==
  /\ sw = "done" /\ slot = "none" /\ ~stopping /\ writer = "none" \* nothing runs
  /\ slot' = "node"                                       \* a node runs
  /\ nodeList' = slotList                                 \* with the slot's list
  /\ address' = IF RebindsFirst THEN "first" ELSE "other" \* and address
  /\ UNCHANGED <<slotList, writer, dv, sw, target, stopping, st>>

\* ---- The stop ----

\* The stop begins: from now on no change or switch starts.
StopBegin ==
  /\ st = "idle"                                          \* not begun
  /\ stopping' = TRUE                                     \* the host stops
  /\ st' = "asking"                                       \* and asks for the slot
  /\ UNCHANGED <<slot, nodeList, slotList, address, writer, dv, sw, target>>

\* The stop takes the slot once nobody writes it.
StopAcquire ==
  /\ st = "asking" /\ writer = "none"                     \* the slot is free
  /\ writer' = "stop"                                     \* it writes now
  /\ st' = "holding"                                      \* and holds it
  /\ UNCHANGED <<slot, nodeList, slotList, address, dv, sw, target, stopping>>

\* It takes the node out of the slot, and returns.
StopTake ==
  /\ st = "holding"                                       \* it holds the slot
  /\ slot' = "none"                                       \* the node is gone
  /\ writer' = "none"                                     \* it lets go
  /\ st' = "done"                                         \* and returns
  /\ UNCHANGED <<nodeList, slotList, address, dv, sw, target, stopping>>

\* Every answer Vera may give, for the fairness that one comes.
VeraAnswers == VeraAccepts \/ VeraRefuses \/ VeraHangs

Next ==
  \/ DevicesBegin \/ DevicesAcquire \/ VeraAnswers               \* the change
  \/ DevicesRelease \/ DevicesCut \/ DevicesDropped               \* its end
  \/ SwitchAcquire \/ SwitchEnds \/ Restart                       \* a switch
  \/ StopBegin \/ StopAcquire \/ StopTake                         \* the stop

\* Fairness: each step of the change, the switch and the stop that can run
\* does; Vera gives some answer; a change Vera does not answer reaches its
\* deadline; a switch that left no node is restarted. Whether the host
\* changes the list, switches, stops, or drops a change is not promised.
Spec ==
  /\ Init                                                  \* start
  /\ [][Next]_vars                                         \* then take steps
  /\ WF_vars(DevicesAcquire) /\ WF_vars(VeraAnswers)       \* the change moves
  /\ WF_vars(DevicesRelease) /\ WF_vars(DevicesCut)        \* and ends
  /\ WF_vars(SwitchEnds) /\ WF_vars(Restart)               \* the switch ends
  /\ WF_vars(StopAcquire) /\ WF_vars(StopTake)             \* the stop ends

\* ---- What must hold ----

\* While nobody writes the slot, it records the list its node holds.
INV_ListMatches == (writer = "none" /\ slot = "node") => slotList = nodeList

\* The node listens where the first one bound, after every restart.
INV_AddressStable == address = "first"

\* A change of the list that asked for the slot returns.
LIVE_DevicesEnd == (dv = "asking") ~> (dv = "done")

\* A stop that began returns.
LIVE_StopReturns == (st = "asking") ~> (st = "done")

====
