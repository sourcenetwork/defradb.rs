---- MODULE ReplicatorRemovalBounds ----
\* Story. Two peers matter here. Peer 1 was added as a replicator, so it has a
\* stored row, a live capability-cache entry, and a removal of it may run.
\* Peer 2 is a stranger nobody ever configured: no row, no incarnation marker,
\* no cache entry. Anyone may still ask to remove peer 2, as often as they like.
\* What can happen: a generation-0 capability prune for either peer, a full
\* removal of the stranger, and peer 1's removal, which first commits on disk
\* and then applies live, while its caller may give up and drop it at any time.
\* What must never happen: a removal of a stranger leaves any state behind
\* (state that would grow without a bound, one entry per stranger), or peer 1's
\* removal commits on disk but never reaches the live registry and cache.
\* Rust: crates/database/p2p/src/explicit_replay.rs
\* ExplicitReplayCapabilityCache::retain_at (the generation-0 branch);
\* crates/engine/storage/src/stores/peerstore/removal.rs RemoveReplicatorAttempt::run
\* (the `removed.is_none() && !has_marker` branch of a full removal);
\* crates/surfaces/p2p-adapter/src/pinc.rs owned_persisted_removal,
\* detached and persisted_removal.
EXTENDS Naturals

\* The guards. Each RED configuration turns one of them off.
\* ZeroOnlyClears: a generation-0 prune only clears an entry that exists.
\* StrangerWritesNothing: a full removal of a never-configured peer writes nothing.
\* OwnedTask: the removal runs as one network task the caller does not own.
\* OwnedCompletion: that task also publishes its successful completion.
CONSTANTS ZeroOnlyClears, StrangerWritesNothing, OwnedTask, OwnedCompletion

\* Peer 1 was added; peer 2 is the stranger.
Known == 1
\* The stranger peer.
Stranger == 2
\* Both peers.
Peers == {Known, Stranger}
\* A removal that has not answered yet.
NoAnswer == 99

\* cache: peers with a capability-cache entry.
\* capabilities: peers whose entry still holds a capability.
\* live: peers registered as live replicators, apart from retained watermarks.
\* rows: peers with a stored replicator row.
\* markers: peers with a stored incarnation marker.
\* answer: the incarnation the stranger's last removal returned.
\* phase: where peer 1's removal task is: "idle" (not started), "durable"
\* (committed on disk), "live" (applied live too), or "dead" (stopped early).
\* dropped: whether peer 1's caller has given up waiting.
\* notified: whether its one successful completion has been published.
VARIABLES cache, capabilities, live, rows, markers, answer, phase, dropped, notified
\* Every variable, for stuttering steps.
vars == <<cache, capabilities, live, rows, markers, answer, phase, dropped, notified>>

\* At the start only peer 1 has any state, and nothing has run.
Init == /\ cache = {Known}
        /\ capabilities = {Known}
        /\ live = {Known}
        /\ rows = {Known}
        /\ markers = {}
        /\ answer = NoAnswer
        /\ phase = "idle"
        /\ dropped = FALSE
        /\ notified = FALSE

\* A generation-0 prune for peer p. With the guard it touches only an entry
\* that exists (clearing its contents, which keeps it in the set); without it
\* an entry is made for a peer that had none.
RetainZero(p) ==
    /\ cache' = IF ZeroOnlyClears \/ p \in cache THEN cache ELSE cache \cup {p}
    /\ capabilities' = capabilities \ {p}
    /\ UNCHANGED <<live, rows, markers, answer, phase, dropped, notified>>

\* A full removal of the stranger. It finds no row and no marker. With the
\* guard it writes nothing and answers incarnation 0; without it it stores a
\* fresh incarnation marker and answers that.
RemoveStranger ==
    /\ markers' = IF StrangerWritesNothing THEN markers ELSE markers \cup {Stranger}
    /\ answer' = IF StrangerWritesNothing THEN 0 ELSE 1
    /\ UNCHANGED <<cache, capabilities, live, rows, phase, dropped, notified>>

\* Peer 1's removal commits on disk: its row goes and its marker is written.
Commit ==
    /\ phase = "idle"
    /\ phase' = "durable"
    /\ rows' = rows \ {Known}
    /\ markers' = markers \cup {Known}
    /\ UNCHANGED <<cache, capabilities, live, answer, dropped, notified>>

\* The task removes the live peer and capabilities, retaining the cache watermark.
\* Its completion belongs to this task, not to the caller that may have left.
ApplyLive ==
    /\ phase = "durable"
    /\ phase' = "live"
    /\ capabilities' = capabilities \ {Known}
    /\ live' = live \ {Known}
    /\ notified' = (OwnedCompletion \/ ~dropped)
    /\ UNCHANGED <<cache, rows, markers, answer, dropped>>

\* The caller gives up. An owned network task keeps running; a task the
\* caller's future owned dies with it, wherever it had got to.
Drop ==
    /\ ~dropped
    /\ dropped' = TRUE
    /\ phase' = IF ~OwnedTask /\ phase \in {"idle", "durable"} THEN "dead" ELSE phase
    /\ UNCHANGED <<cache, capabilities, live, rows, markers, answer, notified>>

\* Any of the steps above, in any order.
Next == \/ \E p \in Peers: RetainZero(p)
        \/ RemoveStranger
        \/ Commit
        \/ ApplyLive
        \/ Drop

\* Every possible run.
Spec == Init /\ [][Next]_vars

\* Only a peer that was added ever has a capability-cache entry.
INV_CacheOnlyForAdded == cache \subseteq {Known}
\* Removing the stranger leaves it with no row and no marker, and answers 0.
INV_StrangerLeavesNothing == /\ Stranger \notin rows
                             /\ Stranger \notin markers
                             /\ answer \in {NoAnswer, 0}
\* A removal is never stopped between its disk commit and its live apply.
INV_DurableReachesLive == ~(phase = "dead" /\ Known \notin rows)
\* Once the removal has applied live, peer 1 is gone on disk and live alike.
INV_LiveMatchesDisk == phase = "live" => (Known \notin rows /\ Known \notin live /\ Known \notin capabilities /\ Known \in cache)
\* A successful owned removal publishes even when its caller stopped waiting.
INV_CompletionSurvivesCaller == phase = "live" => notified
====
