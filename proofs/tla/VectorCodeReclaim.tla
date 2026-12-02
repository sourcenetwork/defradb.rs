---- MODULE VectorCodeReclaim ----
\* A busy index finds no room. It picks a quiet index's current code copy.
\* The quiet index may refresh or disappear before the busy index acts.
\* Only the chosen copy may be removed. Room belongs to whoever charges it next.
\* Rust: diskann/cache/reclaim.rs Registry::reclaim and CodeCache::reclaim_codes.
EXTENDS Naturals, TLC
\* Match the chosen copy when swapping it for an empty one.
CONSTANT MatchCopy
\* Copy identity, charged bytes, reload flag, and registration of the quiet index.
VARIABLES copy, quiet, loading, alive,
\* The busy index's bytes, the choice it saved, and whether it removed another copy.
          busy, picked, wrong

\* The older index starts with all the room, and no search has chosen it yet.
Init ==
    /\ copy = 1 /\ quiet = 2 /\ loading = FALSE /\ alive = TRUE
    /\ busy = 0 /\ picked = 0 /\ wrong = FALSE

\* The busy search saw a refusal, and chooses a quiet, loaded copy.
Pick ==
    /\ picked = 0 /\ busy + quiet = 2
    /\ alive /\ ~loading /\ quiet > 0
    /\ picked' = copy
    /\ UNCHANGED <<copy, quiet, loading, alive, busy, wrong>>

\* A refresh replaces the copy with an empty slot while it builds a new one.
Refresh ==
    /\ alive /\ ~loading /\ copy < 4
    /\ copy' = copy + 1 /\ quiet' = 0 /\ loading' = TRUE
    /\ UNCHANGED <<alive, busy, picked, wrong>>

\* A reload takes whatever room is left and publishes a new copy.
Finish ==
    /\ alive /\ loading /\ copy < 4
    /\ copy' = copy + 1 /\ quiet' = 2 - busy /\ loading' = FALSE
    /\ UNCHANGED <<alive, busy, picked, wrong>>

\* A dropped index leaves the registry. Its outstanding copy can finish draining.
Drop ==
    /\ alive /\ copy < 4
    /\ alive' = FALSE
    /\ UNCHANGED <<copy, quiet, loading, busy, picked, wrong>>

\* The last handle to the dropped index gives its room back.
Drain ==
    /\ ~alive /\ quiet > 0 /\ copy < 4
    /\ copy' = copy + 1 /\ quiet' = 0
    /\ UNCHANGED <<alive, loading, busy, picked, wrong>>

\* Swapping only the chosen copy preserves a newer copy and its reload claim.
Reclaim ==
    /\ picked > 0 /\ copy < 4 /\ ~loading /\ quiet > 0
    /\ (~MatchCopy \/ copy = picked)
    /\ wrong' = (copy # picked)
    /\ copy' = copy + 1 /\ quiet' = 0 /\ picked' = 0
    /\ UNCHANGED <<alive, loading, busy>>

\* A busy search fills a miss only if the shared counter has room.
Fill ==
    /\ busy + quiet < 2
    /\ busy' = busy + 1
    /\ UNCHANGED <<copy, quiet, loading, alive, picked, wrong>>

\* Any of these steps can happen next.
Next == Pick \/ Refresh \/ Finish \/ Drop \/ Drain \/ Reclaim \/ Fill
\* Searches can also wait without changing the cache.
Spec == Init /\ [][Next]_<<copy, quiet, loading, alive, busy, picked, wrong>>
\* The two indexes never reserve more than the operator gave them.
INV_Budget == quiet + busy <= 2
\* A search never evicts a replacement for the copy it selected.
INV_ChosenCopy == ~wrong
====
