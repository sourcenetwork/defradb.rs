--------------------------- MODULE DependencyCommit ---------------------------
EXTENDS Naturals

\* A worker applies changes singly or in a batch. Other changes can wait on those
\* changes, even if they register after the grant was applied. The worker must
\* wake them only after commit, never using keys from a discarded attempt.
\* Rust: merge/merge_handler/batch.rs run_attempt, try_batch_merge_merge;
\* dispatch.rs run_attempt, merge_with_retries, redrive_deferred;
\* composite.rs applied_wake_keys;
\* mod.rs record_wakes, clear_wakes, with_fresh_wakes, release_committed_composite;
\* merge/governance/judge.rs release_merged_composite, release_merged_composite_keys;
\* merge/governance/view.rs DbMergeView reads committed state for a verdict.
\* One retry and one waiter per key suffice to distinguish the handoffs here.
\* The fallback lookup, if requested, is assumed to find readable data.

\* Mode selects a single planted bug; FutureLateWaiter opens an explicitly
\* hypothetical boundary where a waiter can name a late chunk's linked key.
CONSTANTS Mode, FutureLateWaiter

\* Replace-late applies without recording wake keys; the other grants record.
LateGrant == "replace-late"
RecordedGrants == {"linked", "immutable"}
Grants == RecordedGrants \cup {LateGrant}

\* Each grant has distinct keys; their second component is the waiter kind.
CompositeKey(g) == <<g, "composite">>
DocumentKey(g) == <<g, "document">>
Dependency(g) == <<g, IF g = "immutable" THEN "value" ELSE "block">>
\* This is the menu of possible wake keys, not a promise to publish them all.
Keys(g) == {CompositeKey(g), DocumentKey(g), Dependency(g)}

\* The two ordinary dependency kinds can register. Any grant can also have a
\* document waiter. In production, no waiter names the late chunk's own linked
\* key; the optional future case exercises the same fallback with such a waiter.
WaitKeys == {Dependency(g) : g \in RecordedGrants}
            \cup {DocumentKey(g) : g \in Grants}
            \cup (IF FutureLateWaiter THEN {Dependency(LateGrant)} ELSE {})

\* An entry in the attempt's map is empty when absent, or a singleton holding
\* the collected keys. A recorded empty key set is different from no entry.
VARIABLES attempt, phase, applied, wakes, waiting, released, published
\* List all state fields so an idle step can leave them unchanged.
vars == <<attempt, phase, applied, wakes, waiting, released, published>>

\* The predecessor consults the whole wait index by kind, not by exact key.
Awaits(kind) == \E k \in waiting : k[2] = kind

\* Begin one open batch with no grants, waiters, wake keys, or publications.
Init == /\ attempt = 1
        /\ phase = "open"
        /\ applied = {}
        /\ wakes = [g \in Grants |-> {}]
        /\ waiting = {}
        /\ published = {}
        /\ released = {}

\* Apply a grant once in the open batch. Collect the ordinary dependency key
\* regardless of whether a waiter was already registered. Replace-late has no
\* entry, leaving the lookup to the post-commit release.
Apply(g) ==
    /\ phase = "open"
    /\ g \notin applied
    /\ applied' = applied \cup {g}
    \* Red modes snapshot existing waiters or drop one of the dependency kinds.
    /\ LET keys == CASE Mode = "WaitersAtGrant" -> {Dependency(g)} \intersect waiting
                     [] Mode = "DropLinked" /\ g = "linked" -> {}
                     [] Mode = "DropImmutable" /\ g = "immutable" -> {}
                     [] OTHER -> {Dependency(g)}
       IN /\ wakes' = [wakes EXCEPT ![g] = IF g = LateGrant THEN {} ELSE {keys}]
          \* The early-publication mutant exposes a recorded key immediately.
          /\ published' = IF Mode = "PublishEarly" /\ g \in RecordedGrants
                           THEN published \cup keys ELSE published
    /\ UNCHANGED <<attempt, phase, waiting, released>>

\* A dependent can defer on a key at any point in the open batch, even after
\* the grant applied. Waiters are shared across attempts, not stored in wakes.
Register(k) ==
    /\ phase = "open"
    /\ k \notin waiting
    /\ waiting' = waiting \cup {k}
    /\ UNCHANGED <<attempt, phase, applied, wakes, released, published>>

\* A failed attempt drops its private keys without publishing or losing waiters.
Discard ==
    /\ phase = "open"
    /\ phase' = "discarded"
    /\ wakes' = IF Mode = "KeepAborted" THEN wakes ELSE [g \in Grants |-> {}]
    /\ UNCHANGED <<attempt, applied, waiting, released, published>>

\* Try once more after a discard, with no applied grants and the cleared map.
\* KeepAborted instead exposes the previous attempt's entries to this retry.
Retry ==
    /\ phase = "discarded"
    /\ attempt = 1
    /\ attempt' = 2
    /\ phase' = "open"
    /\ applied' = {}
    /\ UNCHANGED <<wakes, waiting, released, published>>

\* Make the batch durable before allowing the post-commit work to start.
Commit ==
    /\ phase = "open"
    /\ applied # {}
    /\ phase' = "durable"
    /\ UNCHANGED <<attempt, applied, wakes, waiting, released, published>>

\* Consume the durable grant's recorded keys, even if no one awaits them. If
\* the entry was absent, read its dependency key only when some waiter awaits
\* that kind. Both paths always release the composite key, and add a document
\* key only when the wait index has document waiters.
Take(g) ==
    /\ phase = "durable"
    /\ g \in applied \ released
    /\ LET extra == IF wakes[g] # {} THEN UNION wakes[g]
                    ELSE IF Mode # "SkipFallback" /\ Awaits(Dependency(g)[2])
                         THEN {Dependency(g)} ELSE {}
           keys == {CompositeKey(g)} \cup extra
                   \cup (IF Awaits("document") THEN {DocumentKey(g)} ELSE {})
       \* Consume the entry and release just the waiters matching these keys.
       IN /\ wakes' = [wakes EXCEPT ![g] = {}]
          /\ waiting' = waiting \ keys
          /\ published' = published \cup keys
    /\ released' = released \cup {g}
    /\ UNCHANGED <<attempt, phase, applied>>

\* The worker is done only after walking every committed grant.
Finish ==
    /\ phase = "durable"
    /\ released = applied
    /\ phase' = "finished"
    /\ UNCHANGED <<attempt, applied, wakes, waiting, released, published>>

\* The worker or a registering dependent can take any enabled next step.
Next == (\E g \in Grants : Apply(g) \/ Take(g))
        \/ (\E k \in WaitKeys : Register(k))
        \/ Discard \/ Retry \/ Commit \/ Finish
\* A continuously enabled post-commit step eventually runs; no such promise
\* is made about granting, retrying, or committing an open batch.
Spec == Init /\ [][Next]_vars
        /\ (\A g \in Grants : WF_vars(Take(g)))
        /\ WF_vars(Finish)

\* Wake keys are never published while the transaction can still be discarded.
INV_NoPublicationBeforeDurable == phase \in {"open", "discarded"} => published = {}
\* Discard leaves no collected keys in the attempt's map.
INV_DiscardClears == phase = "discarded" => \A g \in Grants : wakes[g] = {}
\* An attempt neither holds nor publishes keys for grants it never applied.
INV_AttemptIsolation == phase # "discarded" =>
    \A g \in Grants \ applied : wakes[g] = {} /\ published \intersect Keys(g) = {}
\* Finishing releases every registered waiter matching a committed grant.
INV_DrainCommittedWaiters == phase = "finished" =>
    \A g \in applied : Keys(g) \intersect waiting = {}
\* Finishing publishes every committed composite key and every dependency key
\* collected during the merge. Unrecorded keys are only needed for waiters.
INV_PublishCommittedKeys == phase = "finished" =>
    /\ \A g \in applied : CompositeKey(g) \in published
    /\ \A g \in applied \intersect RecordedGrants : Dependency(g) \in published
\* Once durable, the worker eventually finishes handing off all wake keys.
LIVE_DurableHandoff == (phase = "durable") ~> (phase = "finished")
=============================================================================
