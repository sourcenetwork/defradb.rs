---- MODULE PendingFrontierProbe ----
\* A pending root already fills capacity. Its parent block is initially absent.
\* An arriving descendant starts a storage probe against that old window.
\* The parent can be stored and publish the descendant's waiter before the probe
\* finishes. This model only checks admission of that already verified block.
\* In crates/database/p2p/src/sync/manager/process/pending_dag.rs, `awaits_block`
\* observes the old window, awaits storage, and checks the current reverse index.

\* Select the mutant that ignores a waiter published during the storage await.
CONSTANT SkipWaiterRecheck

\* A single probe, the live index entry, and when the decision observed it.
VARIABLES phase, waiter, waiterAtDecision
\* A stuttering step leaves the probe and index untouched.
vars == <<phase, waiter, waiterAtDecision>>

\* Start at capacity, with the unindexed descendant not yet offered.
Init ==
    /\ phase = "ready"
    /\ waiter = FALSE
    /\ waiterAtDecision = FALSE

\* The initial reverse-index lookup misses and the presence read samples absence.
BeginNegativeProbe ==
    /\ phase = "ready" /\ ~waiter
    /\ phase' = "reading"
    /\ UNCHANGED <<waiter, waiterAtDecision>>

\* Another arrival fills the missing parent and publishes the child's waiter.
\* It may run before the offer, during the probe, or after the decision.
PublishWaiter ==
    /\ ~waiter
    /\ waiter' = TRUE
    /\ UNCHANGED <<phase, waiterAtDecision>>

\* An offer whose waiter already exists needs no storage probe.
AdmitIndexed ==
    /\ phase = "ready" /\ waiter
    /\ phase' = "admitted"
    /\ waiterAtDecision' = TRUE
    /\ UNCHANGED waiter

\* A stale negative result is not a veto: give the current waiter a chance.
FinishNegativeProbe ==
    /\ phase = "reading"
    /\ phase' = IF waiter /\ ~SkipWaiterRecheck THEN "admitted" ELSE "refused"
    /\ waiterAtDecision' = waiter
    /\ UNCHANGED waiter

\* Run one probe or publication step at a time; pausing is allowed.
Next == BeginNegativeProbe \/ PublishWaiter \/ AdmitIndexed \/ FinishNegativeProbe
Spec == Init /\ [][Next]_vars

\* An already indexed descendant cannot be refused by an older negative read.
\* A publication after the decision does not invalidate that earlier result.
INV_NewWaiterAdmitted == waiterAtDecision => phase = "admitted"
=============================================================================
