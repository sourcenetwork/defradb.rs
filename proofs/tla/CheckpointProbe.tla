---- MODULE CheckpointProbe ----
\* A receiver can verify checkpoints without abandoning rooted document fetches.
\* A completed rooted reply either supplies the gap or leaves a compacted gap.
\* Only the latter needs an exact probe so the provider can name its notice.
\* Rust: dag_fetcher.rs poll_fetch_blocks; rooted_request.rs rooted_request.
EXTENDS Naturals
\* Plant the old blanket bypass or an unbounded repeated rooted request.
CONSTANT Bug
\* Track concrete requests, held history resent, and the missing gap.
VARIABLES phase, compacted, requests, resent, gap
\* Every variable participates in the transition relation.
vars == <<phase, compacted, requests, resent, gap>>
\* Both ordinary and compacted histories run with a checkpoint receiver present.
Init ==
    /\ phase = "rooted" /\ compacted \in BOOLEAN
    /\ requests = 0 /\ resent = 0 /\ gap = TRUE
\* A rooted request excludes held history; a blanket frontier request does not.
Rooted ==
    /\ phase = "rooted"
    /\ requests' = requests + 1
    /\ resent' = IF Bug = "blanket" THEN resent + 1 ELSE resent
    /\ gap' = compacted
    /\ phase' = IF compacted THEN "probe" ELSE "done"
    /\ UNCHANGED compacted
\* After a completed rooted response leaves a gap, one exact probe gets a notice.
Probe ==
    /\ phase = "probe"
    /\ requests' = requests + 1
    /\ phase' = IF Bug = "repeat" /\ requests < 3 THEN "probe" ELSE "done"
    /\ gap' = FALSE
    /\ UNCHANGED <<compacted, resent>>
\* Only a rooted fetch followed, if necessary, by a single probe can run.
Next == Rooted \/ Probe
\* Idle peers may stutter.
Spec == Init /\ [][Next]_vars
\* Verifier configuration alone cannot cause held field history to be resent.
HeldNotResent == resent = 0
\* Ordinary histories remain one request; a compacted gap adds only one probe.
RequestBound == requests <= IF compacted THEN 2 ELSE 1
\* A finished request either received the block or recovered its checkpoint.
Complete == phase = "done" => ~gap
====
