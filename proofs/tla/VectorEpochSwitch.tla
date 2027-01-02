---- MODULE VectorEpochSwitch ----
\* A collection truncate retires a vector index's live build without exposing
\* a partially cleared graph. The switch publishes a new live epoch and a
\* cleanup marker in one atomic step. Cleanup removes only keys of the retired
\* epoch, one bounded page at a time. Writes after the switch always land in
\* the new live epoch, so cleanup can resume safely after an interruption.
\*
\* Rust: crates/database/db/src/index/vector/index.rs VectorIndex::begin_epoch_cleanup,
\* VectorIndex::cleanup_page and VectorIndex::save; crates/database/db/src/collection/ops/truncate/deferred.rs
\* DB::truncate_deferred_indexes and VectorEpochStartPage;
\* crates/database/db/src/index/vector/epoch_cleanup.rs begin, cleanup and CleanupPage.
\* A clear of a reindex or a drop under way across the switch, and a merge
\* under way beside such a clear, are DiskAnnMergeClear.tla.
\* This family describes one switch. VectorEpochIdentity.tla additionally
\* covers two switches, an aborted preparation, restart, drop and cache identity.
EXTENDS Integers, FiniteSets

CONSTANT Bug

VARIABLE live, cleanup, keys, live_key, retired, removed, phase

MaxEpoch == 1
MaxKeys == 2
Keys(epoch) == {[epoch |-> epoch, slot |-> slot] : slot \in 1..MaxKeys}
NoEpoch == -1

Init ==
  /\ live = 0
  /\ cleanup = {}
  /\ keys = Keys(0)
  /\ live_key = [epoch |-> 0, slot |-> 1]
  /\ retired = {}
  /\ removed = {}
  /\ phase = "idle"

\* A real switch publishes both the pointer and the cleanup marker together.
Switch ==
  /\ phase = "idle"
  /\ live < MaxEpoch
  /\ LET next == live + 1
         old == live
     IN IF Bug = "split switch"
        THEN /\ live' = next
             /\ cleanup' = {}
             /\ retired' = retired \union {old}
             /\ phase' = "idle"
             /\ live_key' = [epoch |-> next, slot |-> 0]
             /\ UNCHANGED <<keys, removed>>
        ELSE /\ live' = next
             /\ cleanup' = {old}
             /\ retired' = retired \union {old}
             /\ phase' = "cleanup"
             /\ live_key' = [epoch |-> next, slot |-> 0]
             /\ UNCHANGED <<keys, removed>>

\* A write after the switch belongs to the durable live pointer.
Write ==
  /\ LET target == IF Bug = "write retired" /\ cleanup # {}
                  THEN [epoch |-> CHOOSE epoch \in cleanup : TRUE, slot |-> MaxKeys + 1]
                  ELSE [epoch |-> live, slot |-> MaxKeys + 1]
     IN /\ keys' = keys \union {target}
        /\ live_key' = target
        /\ UNCHANGED <<live, cleanup, retired, removed, phase>>

\* One page removes one retired key. A page with no retired key completes.
CleanKey ==
  IF Bug = "clear live" /\ live_key \in keys
  THEN live_key
  ELSE CHOOSE key \in keys : key.epoch \in cleanup

CleanOne ==
  /\ phase = "cleanup"
  /\ cleanup # {}
  /\ IF (Bug = "clear live" /\ live_key \in keys) \/
        (\E key \in keys : key.epoch \in cleanup)
     THEN /\ keys' = keys \ {CleanKey}
          /\ removed' = removed \union {CleanKey}
          /\ UNCHANGED <<live, cleanup, retired, live_key, phase>>
     ELSE /\ cleanup' = {}
          /\ phase' = "done"
          /\ UNCHANGED <<live, keys, live_key, retired, removed>>

Next == Switch \/ Write \/ CleanOne
Spec == Init /\ [][Next]_<<live, cleanup, keys, live_key, retired, removed, phase>>
        /\ WF_<<live, cleanup, keys, live_key, retired, removed, phase>>(Switch)
        /\ WF_<<live, cleanup, keys, live_key, retired, removed, phase>>(CleanOne)

\* Every live epoch is non-negative and keys name concrete epochs.
INV_Types == live \in 0..MaxEpoch /\ \A key \in keys : key.epoch \in 0..MaxEpoch

\* A cleanup phase always names the retired epoch and never the live one.
INV_Isolated == phase = "cleanup" => cleanup # {} /\ live \notin cleanup

\* No cleanup page removes a key from the live epoch.
INV_KeepLive == \A key \in removed : key.epoch # live

\* Only an epoch retired by a switch is ever cleaned.
INV_RetiredOnly == \A key \in removed : key.epoch \in retired

\* Writes remain in the current live epoch after the switch.
INV_NewWriteLive == live_key.epoch = live

\* A published live pointer can never be paired with the idle phase.
INV_Published == live > 0 => phase # "idle"

\* Completion removes every retired key from the graph.
INV_DoneClean == phase = "done" => \A key \in keys : key.epoch \notin retired

\* Fair cleanup pages eventually finish.
PROP_Finishes == <>(phase = "done")
====
