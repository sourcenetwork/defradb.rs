---- MODULE CheckpointProbe ----
\* A receiver can verify checkpoints without abandoning rooted document fetches.
\* A completed rooted reply either supplies the gap or leaves a compacted gap.
\* Only the latter needs an exact probe so the provider can name its notice.
\* A verified notice then needs its certified heads fetched; only when that
\* fetch completes is the checkpoint installed and the gap closed. A failed
\* head fetch leaves the gap open, and the fetch reports it unresolved.
\* Rust: dag_fetcher.rs poll_fetch_blocks, recover_checkpoint;
\* rooted_request.rs rooted_request.
EXTENDS Naturals
\* Plant the old blanket bypass, a repeated probe, or an install without heads.
CONSTANT Bug
\* Track concrete requests, held history resent, the missing gap, and whether
\* the certified heads arrived.
VARIABLES phase, compacted, requests, resent, gap, headsLanded, installed, rootedDone, probed, haves
\* Every variable participates in the transition relation.
vars == <<phase, compacted, requests, resent, gap, headsLanded, installed, rootedDone, probed, haves>>
\* Both ordinary and compacted histories run with a checkpoint receiver present.
Init ==
    /\ phase = "rooted" /\ compacted \in BOOLEAN
    /\ requests = 0 /\ resent = 0 /\ gap = TRUE /\ headsLanded = FALSE /\ installed = FALSE
    /\ rootedDone = FALSE /\ probed = FALSE /\ haves \in BOOLEAN \* Fresh and steady receivers share the same budget.
\* A rooted request excludes held history; a blanket frontier request does not.
Rooted ==
    /\ phase = "rooted"
    /\ requests' = requests + 1
    /\ resent' = IF Bug = "blanket" THEN resent + 1 ELSE resent
    /\ gap' = compacted
    /\ phase' = IF compacted THEN "probe" ELSE "done"
    /\ rootedDone' = TRUE \* A whole rooted reply has finished, not merely landed its root.
    /\ UNCHANGED <<compacted, headsLanded, installed, probed, haves>>
\* After a completed rooted response leaves a gap, one exact probe gets a
\* notice. The notice alone closes nothing: the certified heads come next.
Probe ==
    /\ phase = "probe" \/ (Bug = "eager" /\ phase = "rooted") \* RED probes merely because the root is held.
    /\ requests' = requests + IF Bug = "reroot" /\ ~haves THEN 2 ELSE 1 \* RED repeats the root for fresh receivers.
    /\ probed' = TRUE \* The completion evidence is spent on this probe.
    /\ phase' = IF Bug = "repeat" /\ requests < 3 THEN "probe" ELSE "heads"
    /\ UNCHANGED <<compacted, resent, gap, headsLanded, installed, rootedDone, haves>>
\* Head fetch and installation can fail independently.
FetchHeads ==
    /\ phase = "heads"
    /\ requests' = requests + 1
    /\ \E ok \in BOOLEAN :
        /\ headsLanded' = ok
        /\ phase' = IF ok \/ Bug = "nohead" THEN "install" ELSE "done"
    /\ UNCHANGED <<compacted, resent, gap, installed, rootedDone, probed, haves>>

Install ==
    /\ phase = "install"
    /\ installed' \in BOOLEAN
    /\ gap' = ~(installed' \/ Bug = "noinstall")
    /\ phase' = "done"
    /\ UNCHANGED <<compacted, requests, resent, headsLanded, rootedDone, probed, haves>>

Next == Rooted \/ Probe \/ FetchHeads \/ Install
Spec == Init /\ [][Next]_vars
HeldNotResent == resent = 0
RequestBound == requests <= IF compacted THEN 3 ELSE 1
Complete == (phase = "done" /\ ~gap) => (~compacted \/ (headsLanded /\ installed))
Resolved == phase = "done" => (gap = (compacted /\ ~installed))
\* A locally held root or named have alone never authorizes an exact probe.
ProbeAfterCompletion == probed => rootedDone
====
