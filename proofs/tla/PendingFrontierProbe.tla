---- MODULE PendingFrontierProbe ----
\* A verified offer misses the index at capacity. Even a complete window
\* of another document in this collection may have a newly arrived parent.
\* While storage is suspended a parent can publish the
\* offered child as a waiter or omit it from a full window. Check changed
\* roots once more and defer if their view changes again.
\* Rust: crates/database/p2p/src/sync/manager/pending.rs needs_probe and
\* manager/process/pending_dag.rs awaits_block, after PushLog verification.

\* Each red run breaks one selection or revalidation rule.
CONSTANT Bug

\* A and B name documents, not window states. Empty denotes a collection
\* head. A also exists in tasks, where its fields do not belong to notes.
Roots == {<<"notes", "A">>, <<"notes", "B">>, <<"notes", "">>, <<"tasks", "A">>, <<"tasks", "">>}
\* A and B may each be the only root containing the shared child.
Candidates(msg) ==
    {r \in Roots : Bug = "allRoots" \/
        (r[1] = msg[1] /\ (Bug # "skipShared" \/ r[2] = msg[2] \/ r[2] = "" \/ msg[2] = ""))}

\* The chosen source and the snapshots for which storage is actually read.
VARIABLES offer, phase, publication, sampled, source, probed
vars == <<offer, phase, publication, sampled, source, probed>> \* All state.

\* One probe starts with a complete window that does not name this child.
Init ==
    /\ offer \in {<<"notes", "A">>, <<"notes", "B">>, <<"notes", "">>, <<"other", "C">>}
    /\ source \in {<<"notes", "A">>, <<"notes", "B">>} \* Stale or omitted.
    /\ probed = {} \* No reads yet.
    /\ phase = "ready" \* The first index lookup has not run.
    /\ publication = "old" \* Its parent is absent.
    /\ sampled = "old" \* No more recent version has been read.

\* A parent can publish an exact waiter or a window omitting this child.
\* A second change during the extra read can also reveal an omission.
Publish ==
    /\ phase \in {"ready", "reading", "checking"} \* Before the decision.
    /\ offer[1] = source[1] \* Only matching collections share this child.
    /\ publication \in {"old", "changed"} \* At most two publications.
    /\ publication' \in IF publication = "old" THEN {"waiter", "omitted", "changed"}
                         ELSE {"waiter", "omitted"} \* The second update exposes the child.
    /\ UNCHANGED <<offer, phase, sampled, source, probed>> \* A suspended read keeps its view.

\* An exact waiter admits without storage. Otherwise snapshot the candidate.
Start ==
    /\ phase = "ready" \* The initial lookup uses the live index.
    /\ probed' = IF publication = "waiter" THEN {} ELSE Candidates(offer)
    /\ phase' = IF publication = "waiter" THEN "admitted"
                ELSE IF probed' = {} THEN "refused" ELSE "reading"
    /\ sampled' = publication \* Storage will answer for this view.
    /\ UNCHANGED <<offer, publication, source>> \* No publication by the reader.

\* Storage finds the offered link in an omitted window's DAG. A miss checks
\* the index first, then checks whether the view still suffices to refuse.
Finish ==
    /\ phase \in {"reading", "checking"} \* A storage response has returned.
    /\ phase' = CASE sampled = "omitted" /\ source \in probed -> "admitted"
                  [] OTHER ->
                       IF publication = "waiter" /\ Bug # "noWaiterRecheck" THEN "admitted"
                       ELSE IF sampled = publication \/ publication = "waiter" \/ Bug = "stale" \/ source \notin probed
                            THEN "refused" \* No relevant change, or the bug ignored one.
                       ELSE IF phase = "reading" THEN "checking" \* Revisit changed candidates.
                       ELSE IF Bug = "refuseChurn" THEN "refused" ELSE "deferred"
    /\ sampled' = publication \* The additional check uses the new snapshot.
    /\ probed' = IF phase' = "checking" THEN {source} ELSE probed
    /\ UNCHANGED <<offer, publication, source>> \* No publication by the reader.

\* An expired lookup defers, even if a waiter was indexed during the read.
Timeout ==
    /\ phase \in {"reading", "checking"}
    /\ phase' = IF Bug = "timeoutRefuses" THEN "refused" ELSE "deferred"
    /\ UNCHANGED <<offer, publication, sampled, source, probed>>

\* Each step is a lookup, publication or storage response. Pauses are allowed.
Next == Start \/ Publish \/ Finish \/ Timeout
Spec == Init /\ [][Next]_vars

\* Storage is never consulted outside the offer's scope.
INV_ProbeScope ==
    /\ (offer[1] = "other" => phase \in {"ready", "refused"})
    /\ \A r \in probed : r[1] = offer[1]

\* A decision cannot ignore an exact waiter published during either read.
INV_NewWaiterAdmitted ==
    publication = "waiter" => phase # "refused"
\* An omitted child needs a fresh check; continuing churn is not a negative answer.
INV_OmissionNotRefused == publication = "omitted" => phase # "refused"
=============================================================================
