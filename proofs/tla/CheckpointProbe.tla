---- MODULE CheckpointProbe ----
\* A receiver can verify checkpoints without abandoning ordinary rooted fetches.
\* A rooted reply may land the root while leaving a pruned gap behind it.
\* Only that reply permits one exact probe so the provider can name its notice.
\* A verified notice then needs its certified heads fetched; only after those
\* heads land and installation succeeds is the gap closed. A failed head fetch
\* or a refused installation leaves the gap open, and the fetch reports it
\* unresolved.
\* Rust: dag_fetcher.rs poll_fetch_blocks_with_reply, recover_checkpoint;
\* rooted_request.rs rooted_request; ProviderFetchState.
EXTENDS Naturals, FiniteSets
\* Bug plants one broken guard: a blanket request, eager or repeated probe,
\* missing heads, or installation without a successful install
\* (Bug = "noinstall"). Bug = "none" is the production guard set.
CONSTANT Bug
\* DynTransport::block_sync_success_is_durable forwards the transport's guarantee.
Durable(flag) == IF Bug = "forgetDurability" THEN FALSE ELSE flag
\* Both ordinary and compacted histories run with a checkpoint receiver present.
\* Providers A and B are the two identities that can answer a fetch attempt.
Providers == {"A", "B"}
\* An attempt number distinguishes evidence left by an older attempt.
Attempts == 0..1
\* Track the request count, held history resent, whether a gap exists, whether
\* certified heads and installation completed, and the evidence for the probe.
VARIABLES phase, compacted, requests, resent, gap, headsLanded, installed,
          rootedDone, probed, haves, attempt, currentProvider, rootWasMissing,
          rootLanded, evidenceAvailable, rootedProvider, rootedAttempt,
          probeProvider, probeAttempt
\* Once a reply completes, poll_fetch_blocks_with_reply waits only for non-durable transports.
LandingGrace == rootedDone => (\A flag \in BOOLEAN : (~Durable(flag)) = (~flag))
\* Every variable participates in the transition relation.
vars == <<phase, compacted, requests, resent, gap, headsLanded, installed,
          rootedDone, probed, haves, attempt, currentProvider, rootWasMissing,
          rootLanded, evidenceAvailable, rootedProvider, rootedAttempt,
          probeProvider, probeAttempt>>
\* A fetch starts at its rooted request with no probe evidence yet.
Init ==
    /\ phase = "rooted" /\ compacted \in BOOLEAN
    /\ requests = 0 /\ resent = 0 /\ gap = TRUE
    /\ headsLanded = FALSE /\ installed = FALSE
    /\ rootedDone = FALSE /\ probed = FALSE /\ haves \in BOOLEAN
    /\ attempt = 0 /\ currentProvider \in Providers
    /\ rootWasMissing \in BOOLEAN /\ rootLanded = FALSE
    /\ evidenceAvailable = FALSE
    /\ rootedProvider = "none" /\ rootedAttempt = 0
    /\ probeProvider = "none" /\ probeAttempt = 0

\* A rooted request excludes held history; a blanket frontier request does not.
Rooted ==
    /\ phase = "rooted"
    /\ requests' = requests + 1
    /\ resent' = IF Bug = "blanket" THEN resent + 1 ELSE resent
    /\ gap' = compacted
    /\ rootLanded' = (rootWasMissing \/ Bug = "heldroot")
    /\ evidenceAvailable' = IF rootLanded' THEN TRUE ELSE evidenceAvailable
    /\ rootedProvider' = IF rootLanded' THEN currentProvider ELSE rootedProvider
    /\ rootedAttempt' = IF rootLanded' THEN attempt ELSE rootedAttempt
    /\ rootedDone' = TRUE
    /\ phase' = IF compacted THEN "probe" ELSE "done"
    /\ UNCHANGED <<compacted, headsLanded, installed, probed, haves, attempt,
                  currentProvider, rootWasMissing, probeProvider, probeAttempt>>

\* The provider list may rotate between the rooted reply and the exact probe.
RotateProvider ==
    /\ phase = "probe" /\ evidenceAvailable
    /\ \E provider \in Providers:
        /\ provider # currentProvider /\ currentProvider' = provider
    /\ UNCHANGED <<phase, compacted, requests, resent, gap, headsLanded, installed,
                  rootedDone, probed, haves, attempt, rootWasMissing, rootLanded,
                  evidenceAvailable, rootedProvider, rootedAttempt, probeProvider,
                  probeAttempt>>

\* After a rooted reply lands the root and leaves a gap, one exact probe gets a
\* notice. The notice alone closes nothing: the certified heads come next.
Probe ==
    /\ (phase = "probe" \/ (Bug = "eager" /\ phase = "rooted"))
    /\ (Bug = "eager" \/ Bug = "repeat" \/
        (evidenceAvailable /\ rootedProvider = currentProvider /\ rootedAttempt = attempt) \/
        (Bug = "wrongprovider" /\ rootedProvider # "none") \/
        (Bug = "carryattempt" /\ rootedProvider = currentProvider))
    /\ requests' = requests + IF Bug = "reroot" /\ ~haves THEN 2 ELSE 1
    /\ probed' = TRUE
    /\ probeProvider' = currentProvider
    /\ probeAttempt' = attempt
    /\ evidenceAvailable' = FALSE
    /\ phase' = IF Bug = "repeat" /\ requests < 3 THEN "probe" ELSE "heads"
    /\ UNCHANGED <<compacted, resent, gap, headsLanded, installed, rootedDone, haves,
                  attempt, currentProvider, rootWasMissing, rootLanded,
                  rootedProvider, rootedAttempt>>

\* A later attempt starts without evidence from an earlier provider reply.
NewAttempt ==
    /\ phase = "done" /\ attempt = 0
    /\ phase' = "rooted" /\ attempt' = 1
    /\ requests' = 0 /\ resent' = 0 /\ gap' = TRUE
    /\ headsLanded' = FALSE /\ installed' = FALSE
    /\ rootedDone' = FALSE /\ probed' = FALSE
    /\ rootWasMissing' = FALSE /\ rootLanded' = FALSE
    /\ probeProvider' = "none" /\ probeAttempt' = 0
    /\ evidenceAvailable' = IF Bug = "carryattempt" THEN evidenceAvailable ELSE FALSE
    /\ rootedProvider' = IF Bug = "carryattempt" THEN rootedProvider ELSE "none"
    /\ rootedAttempt' = IF Bug = "carryattempt" THEN rootedAttempt ELSE 0
    /\ UNCHANGED <<compacted, haves, currentProvider>>

\* Head fetch and installation can fail independently.
FetchHeads ==
    /\ phase = "heads"
    /\ requests' = requests + 1
    /\ \E ok \in BOOLEAN:
        /\ headsLanded' = ok
        /\ phase' = IF ok \/ Bug = "nohead" THEN "install" ELSE "done"
    /\ UNCHANGED <<compacted, resent, gap, installed, rootedDone, probed, haves,
                  attempt, currentProvider, rootWasMissing, rootLanded,
                  evidenceAvailable, rootedProvider, rootedAttempt, probeProvider,
                  probeAttempt>>

\* Installation closes the gap only when the certified heads and install both
\* succeed. A refused install leaves the gap open.
Install ==
    /\ phase = "install"
    /\ installed' \in BOOLEAN
    /\ gap' = ~(installed' \/ Bug = "noinstall")
    /\ phase' = "done"
    /\ UNCHANGED <<compacted, requests, resent, headsLanded, rootedDone, probed, haves,
                  attempt, currentProvider, rootWasMissing, rootLanded,
                  evidenceAvailable, rootedProvider, rootedAttempt, probeProvider,
                  probeAttempt>>

\* Any actor may take its next enabled step.
Next == Rooted \/ RotateProvider \/ Probe \/ NewAttempt \/ FetchHeads \/ Install
\* Stuttering permits an idle or stopped peer.
Spec == Init /\ [][Next]_vars

\* A rooted request never resends held history.
HeldNotResent == resent = 0
\* A compacted fetch needs at most rooted, probe, and head requests; ordinary fetches need one.
RequestBound == requests <= IF compacted THEN 3 ELSE 1
\* Finishing without a gap requires both certified heads and installation for compacted history.
Complete == (phase = "done" /\ ~gap) => (~compacted \/ (headsLanded /\ installed))
\* A finished fetch has no gap exactly when the compacted checkpoint is installed.
Resolved == phase = "done" => (gap = (compacted /\ ~installed))
\* A locally held root or named have alone never authorizes an exact probe.
ProbeAfterCompletion == probed => rootedDone
\* Probe evidence must belong to the provider and attempt that use it.
ProviderScoped == probeProvider = "none" \/
    (probeProvider = rootedProvider /\ probeAttempt = rootedAttempt)
\* A probe is earned only when the reply landed a root the receiver was missing.
ProbeAfterLanding == probed => rootWasMissing
====
