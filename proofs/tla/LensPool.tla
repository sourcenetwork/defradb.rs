----------------------------- MODULE LensPool -----------------------------
\* Three calls share a registered module. A private pool is an optional fast path.
\* Decide before reading input, keep the module alive, and never wait or replay.
\* Rust: crates/foundation/lens/src/engine/pool/mod.rs PoolLeases::claim;
\* crates/foundation/lens/src/engine/call/stream.rs start, CallStream::finish;
\* crates/foundation/lens/src/engine/clock.rs EpochTick::tick.
EXTENDS Naturals, FiniteSets
\* Each switch restores one unsafe shortcut, witnessed by its own RED configuration.
CONSTANTS Exclusive, Retain, Preselect, TwoStacks, SafeAlloc, TableBound, TickBoth
\* Two ordinary calls can race; a third shape needs on-demand allocation.
Calls == {1, 2, 3}
\* Admission, execution, ownership, input consumption, and backend epoch progress.
VARIABLES phase, backend, owners, reads, removed, destroyed, stacks, table, ticks
\* All state used in the next-state relation.
vars == <<phase, backend, owners, reads, removed, destroyed, stacks, table, ticks>>
\* Start with a registered, unused pool and three unstarted calls.
Init == /\ phase = [c \in Calls |-> 0] /\ backend = [c \in Calls |-> "none"]
        /\ owners = {} /\ reads = [c \in Calls |-> 0]
        /\ removed = FALSE /\ destroyed = FALSE /\ stacks = 0 /\ table = 0 /\ ticks = 0
\* Pick the entire call's backend before any guest execution or input read.
Choose == \E c \in Calls:
  /\ phase[c] = 0 /\ ~removed
  /\ LET pooled == (owners = {} \/ ~Exclusive) /\ (c # 2 \/ ~SafeAlloc) IN
       /\ backend' = [backend EXCEPT ![c] = IF pooled THEN "pool" ELSE "demand"]
       /\ owners' = IF pooled THEN owners \cup {c} ELSE owners
  /\ phase' = [phase EXCEPT ![c] = 1]
  /\ UNCHANGED <<reads, removed, destroyed, stacks, table, ticks>>
\* A call starts once and reads exactly once in this small input model.
Run == \E c \in Calls:
  /\ phase[c] = 1 /\ phase' = [phase EXCEPT ![c] = 2]
  /\ reads' = [reads EXCEPT ![c] = @ + 1]
  /\ stacks' = IF backend[c] = "pool" THEN (IF c # 2 THEN 2 ELSE 3) ELSE stacks
  /\ table' = IF backend[c] = "pool" /\ ~TableBound THEN 3 ELSE table
  /\ UNCHANGED <<backend, owners, removed, destroyed, ticks>>
\* Switching after effects plants a replay that cannot undo the first input read.
Replay == /\ ~Preselect /\ \E c \in Calls:
             /\ phase[c] = 2 /\ backend[c] = "pool"
             /\ backend' = [backend EXCEPT ![c] = "demand"]
             /\ phase' = [phase EXCEPT ![c] = 1]
          /\ UNCHANGED <<owners, reads, removed, destroyed, stacks, table, ticks>>
\* Store cleanup finishes before returning its resource lease.
End == \E c \in Calls:
  /\ phase[c] = 2 /\ phase' = [phase EXCEPT ![c] = 3] /\ owners' = owners \ {c}
  /\ UNCHANGED <<backend, reads, removed, destroyed, stacks, table, ticks>>
\* Unregistration drops the store's reference, but active leases retain their module.
Remove == /\ ~removed /\ removed' = TRUE
          /\ destroyed' = (owners = {} \/ ~Retain)
          /\ UNCHANGED <<phase, backend, owners, reads, stacks, table, ticks>>
\* The single clock must advance every live pool, not just the primary engine.
Tick == /\ owners # {} /\ ticks < 1 /\ ticks' = IF TickBoth THEN 1 ELSE 2
        /\ UNCHANGED <<phase, backend, owners, reads, removed, destroyed, stacks, table>>
\* The environment may interleave calls, unregistration and the clock, or pause.
Next == Choose \/ Run \/ Replay \/ End \/ Remove \/ Tick \/ UNCHANGED vars
\* At most one call can enter the module's allocator mutexes.
INV_Exclusive == Cardinality(owners) <= 1
\* Cleanup cannot race an active allocation or guest execution.
INV_Retained == destroyed => owners = {}
\* No input is consumed twice after a late backend change.
INV_Once == \A c \in Calls: reads[c] <= 1
\* Safe allocators need at most the two reserved async stacks.
INV_Stacks == stacks <= (IF TwoStacks THEN 2 ELSE 1)
\* Declared growth cannot exceed the reserved table capacity of two in this model.
INV_Table == table <= 2
\* An allocated epoch tick is delivered to the pooled backend.
INV_Ticks == ticks <= 1
\* This is a bounded safety model, not a fairness promise for the optional optimization.
Spec == Init /\ [][Next]_vars
=============================================================================
