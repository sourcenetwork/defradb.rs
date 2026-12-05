---- MODULE EmbeddedVeraActiveAddress ----
\* The story, in plain words.
\*
\* An account runs a Vera deployment on two devices, A and B, and a backup
\* that follows whichever of them is active. The backup's host configured
\* the address of the device it follows (HostDevice::Backup's `active`,
\* crates/engine/vera-embedded/src/host/device.rs). Device A may start
\* again on another address. It then tells the backup where it is now, and
\* the backup's Vera node reports the new address (EmbeddedNode::
\* active_address and active_moved in vera.rs); Vera stores nothing.
\*
\* The backup's host keeps the new address in a record of its own in the
\* node's directory (HostedNode::active_moved, crates/engine/vera-embedded/
\* src/host/active.rs): it writes the record, replacing it whole, and then
\* tells its caller. When the backup starts again, possibly on a port the
\* active device no longer reaches, it dials the recorded address in place
\* of the configured one (active::applied, called from device::settings).
\* The record names the configured address it replaces; a backup whose host
\* configured another device, as after a switch to device B, ignores it
\* (active::dialed).
\*
\* Who acts:
\*   * device A, which moves once, from "a0" to "a1";
\*   * the active device, which reaches the backup while the backup dials
\*     it or listens where the active device's host has it, and tells it its
\*     address; the backup then dials that address;
\*   * the host's watch, which sees a new address, writes the record and
\*     then reports the address;
\*   * a switch, which makes device B, at "b0", the device the backup
\*     follows and the address its host configured;
\*   * a restart of the backup, at any moment, also in the middle of the
\*     watch: it starts on another port, which the active device's host does
\*     not have, and forgets what it was told.
\*
\* What must never happen:
\*   1. the backup starts again and dials an address other than the active
\*      device's, although its host knew where that device is: the
\*      configuration names it, or the host was told it - INV_DialsActive;
\*   2. the watch, having seen an address, never finishes - LIVE_WatchEnds.
\*
\* The Rust code each guard models:
\*   StartsFromRecord crates/engine/vera-embedded/src/host/active.rs applied
\*                    and recorded (a backup's load), called by
\*                    device::settings: a start dials the recorded address
\*                    in place of the configured one;
\*   RecordsFirst     crates/engine/vera-embedded/src/host/active.rs
\*                    HostedNode::active_moved, which stores the record
\*                    (active::store, a staged file renamed over the old one)
\*                    before it returns the address;
\*   KeyedRecord      crates/engine/vera-embedded/src/host/active.rs dialed,
\*                    which applies the record only to the configured
\*                    address it was recorded for.
\* The record's write is one atomic step here; how overlapping writes and a
\* crash keep it whole is EmbeddedVeraActiveRecord.tla.
\* Vera's own steps: vera-node:src/embedded/active_address.rs in vera.rs,
\* EmbeddedNode::active_address and active_moved, and the active device's
\* announcement and dialing (docs/embedded-node.md, "An active device that
\* moved").
\* Regressions, each failing with its guard reverted:
\* crates/entry-points/defra-node/tests/embedded_vera/device_terms.rs
\* a_backup_dials_the_address_its_active_device_moved_to_after_its_own_restart
\* (StartsFromRecord, RecordsFirst);
\* crates/engine/vera-embedded/src/host/active.rs tests
\* a_backup_starts_against_the_recorded_address (StartsFromRecord) and
\* a_record_replaces_only_the_address_it_was_recorded_for (KeyedRecord).

CONSTANTS
  StartsFromRecord, \* TRUE: a start dials the recorded address
  RecordsFirst,     \* TRUE: the watch writes the record before it reports
  KeyedRecord       \* TRUE: the record replaces only the address it names

\* The addresses: device A's first and later one, device B's, and none.
Addresses == {"a0", "a1", "b0"}
None == "none"

VARIABLES
  holder,    \* the device the backup follows: "A" or "B"
  addrA,     \* where device A listens: "a0", or "a1" once it moved
  conf,      \* the active device's address the backup's host configured
  recorded,  \* whether the host's record exists
  recConf,   \* the configured address the record replaces
  recAddr,   \* the announced address the record holds
  dial,      \* the address the backup's Vera node dials now
  reachable, \* whether the active device's host has the backup's address
  learnt,    \* the address the backup was told, or None
  watch,     \* the host's watch: "idle", or "seen" with an address to write
  seenConf,  \* the configured address the watch saw the new one replace
  seenAddr,  \* the address the watch saw
  reported,  \* the address the watch reported to the host's caller, or None
  restarted  \* TRUE right after the backup started again

vars == <<holder, addrA, conf, recorded, recConf, recAddr, dial, reachable,
          learnt, watch, seenConf, seenAddr, reported, restarted>> \* all of them

\* Where the active device listens.
Active == IF holder = "A" THEN addrA ELSE "b0"

\* The address a start dials for the configured `c`: the recorded one when
\* the record replaces `c`; without KeyedRecord, the recorded one whatever
\* it replaces.
Dialed(c) ==
  IF recorded /\ (recConf = c \/ ~KeyedRecord)
    THEN recAddr \* the address the record holds
    ELSE c       \* the configured address

TypeOK ==
  /\ holder \in {"A", "B"}                                \* a device
  /\ addrA \in {"a0", "a1"}                               \* A's address
  /\ conf \in Addresses                                   \* configured
  /\ recorded \in BOOLEAN                                 \* a flag
  /\ recConf \in Addresses                                \* what it replaces
  /\ recAddr \in Addresses                                \* what it holds
  /\ dial \in Addresses                                   \* where it dials
  /\ reachable \in BOOLEAN                                \* a flag
  /\ learnt \in Addresses \cup {None}                     \* told or not
  /\ watch \in {"idle", "seen"}                           \* the watch's step
  /\ seenConf \in Addresses                               \* what it replaces
  /\ seenAddr \in Addresses                               \* what it saw
  /\ reported \in Addresses \cup {None}                   \* told the caller
  /\ restarted \in BOOLEAN                                \* a flag

Init ==
  /\ holder = "A"         \* the backup follows device A
  /\ addrA = "a0"         \* at its first address
  /\ conf = "a0"          \* which the host configured
  /\ recorded = FALSE     \* the host has recorded nothing
  /\ recConf = "a0"       \* (unread while nothing is recorded)
  /\ recAddr = "a0"       \* (unread while nothing is recorded)
  /\ dial = "a0"          \* the backup dials it
  /\ reachable = TRUE     \* and A's host has the backup's address
  /\ learnt = None        \* nobody told the backup anything yet
  /\ watch = "idle"       \* the watch waits
  /\ seenConf = "a0"      \* nothing seen yet
  /\ seenAddr = "a0"      \* nothing seen yet
  /\ reported = None      \* nothing reported
  /\ restarted = FALSE    \* the backup has not started again

\* Device A starts again on its later address, while it is active.
Move ==
  /\ holder = "A" /\ addrA = "a0"                         \* A, not moved yet
  /\ addrA' = "a1"                                        \* it moved
  /\ restarted' = FALSE                                   \* not a restart
  /\ UNCHANGED <<holder, conf, recorded, recConf, recAddr, dial, reachable,
                 learnt, watch, seenConf, seenAddr, reported>>

\* The active device reaches the backup: the backup dials it, or the
\* active device dials the backup where its host has it. It tells the
\* backup its address, which the backup dials from then on.
Announce ==
  /\ dial = Active \/ reachable                           \* they meet
  /\ learnt' = Active                                     \* told
  /\ dial' = Active                                       \* and dials it
  /\ restarted' = FALSE                                   \* not a restart
  /\ UNCHANGED <<holder, addrA, conf, recorded, recConf, recAddr, reachable,
                 watch, seenConf, seenAddr, reported>>

\* The watch sees an address other than the one the backup dials by its
\* host's configuration and record. It keeps the configured address it
\* saw, which the record will name. Without RecordsFirst it reports the
\* address at once.
See ==
  /\ watch = "idle" /\ learnt # None                      \* something told
  /\ learnt # Dialed(conf)                        \* and it is new
  /\ watch' = "seen"                                      \* to be written
  /\ seenConf' = conf                                     \* replacing this
  /\ seenAddr' = learnt                                   \* with this
  /\ reported' = IF RecordsFirst THEN reported ELSE learnt \* early report
  /\ restarted' = FALSE                                   \* not a restart
  /\ UNCHANGED <<holder, addrA, conf, recorded, recConf, recAddr, dial,
                 reachable, learnt>>

\* The watch writes the record, whole, and reports the address.
Write ==
  /\ watch = "seen"                                       \* seen, unwritten
  /\ recorded' = TRUE                                     \* written whole:
  /\ recConf' = seenConf                                  \* what it replaces
  /\ recAddr' = seenAddr                                  \* and the address
  /\ reported' = seenAddr                                 \* then reported
  /\ watch' = "idle"                                      \* and it waits
  /\ restarted' = FALSE                                   \* not a restart
  /\ UNCHANGED <<holder, addrA, conf, dial, reachable, learnt, seenConf,
                 seenAddr>>

\* A switch makes device B the active device: the backup follows it, at
\* the address its host has for it, which is now the configured one.
SwitchToB ==
  /\ holder = "A"                                         \* A was active
  /\ holder' = "B"                                        \* B is
  /\ conf' = "b0"                                         \* configured
  /\ dial' = "b0"                                         \* and dialed
  /\ learnt' = None                                       \* told nothing yet
  /\ restarted' = FALSE                                   \* not a restart
  /\ UNCHANGED <<addrA, recorded, recConf, recAddr, reachable, watch,
                 seenConf, seenAddr, reported>>

\* The backup starts again on another port, at any moment: what it was
\* told is gone, a write the watch had not made is lost, and the active
\* device's host no longer reaches it. It dials by its host's configuration
\* and, with StartsFromRecord, by the record.
Restart ==
  /\ dial' = IF StartsFromRecord THEN Dialed(conf) ELSE conf \* where
  /\ reachable' = FALSE                                   \* not found by A
  /\ learnt' = None                                       \* told nothing
  /\ watch' = "idle"                                      \* the watch is gone
  /\ restarted' = TRUE                                    \* it just started
  /\ UNCHANGED <<holder, addrA, conf, recorded, recConf, recAddr, seenConf,
                 seenAddr, reported>>

Next ==
  \/ Move \/ Announce \/ SwitchToB                        \* the devices
  \/ See \/ Write                                         \* the host's watch
  \/ Restart                                              \* a restart

\* Fairness: a watch that saw an address writes it. Whether devices move,
\* switch or restart is not promised.
Spec == Init /\ [][Next]_vars /\ WF_vars(Write)

\* ---- What must hold ----

\* Whether the backup's host knows where the active device is: its
\* configuration names it, or the watch reported it.
HostKnows == conf = Active \/ reported = Active

\* A backup that just started dials the active device whenever its host
\* knew where that device is.
INV_DialsActive == (restarted /\ HostKnows) => dial = Active

\* A watch that saw an address finishes with it.
LIVE_WatchEnds == (watch = "seen") ~> (watch = "idle")

====
