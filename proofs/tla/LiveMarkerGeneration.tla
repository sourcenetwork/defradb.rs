---------------------- MODULE LiveMarkerGeneration ----------------------
\* Story. One document is replicated to one peer. Two live writes each commit
\* a new head of it and register the document's retry marker; at the same time
\* the existing-documents replay of a fresh install registers a marker for the
\* same document. Each registration takes a generation from one shared
\* counter outside its transaction, so a later allocation can commit first,
\* and the write with the newer head can hold the older generation. A marker
\* is written only when no newer generation holds the scope. A live write
\* whose generation a newer marker supersedes is owed by that marker: its push
\* still goes out, at its own older generation, and nothing reports it
\* undurable. An acknowledgement clears the marker only at its own generation
\* (the generation fence), and only if, when its push landed, its head was
\* still the document's whole frontier (the head fence). Without the head
\* fence, the writer with the older head and the newer generation clears the
\* marker its newer head still needs.
\* The replay allocates and registers its marker before it reads the heads, and
\* once its push lands it clears that marker only if those heads are still
\* current. A live write that lands before the read is therefore included in
\* the snapshot the replay sends. When a live write has already replaced the
\* replay's marker, the replay's stale failure may only refresh the marker it
\* still owns. Recreating a marker after the live write acknowledged the current
\* heads would park a delivered write on the retry sweep. The retry sweep sends
\* the current heads of any marked scope and clears it.
\* The document is under a policy, and the peer may be sent it only while it
\* holds `share` on it in the sender's log, which a grant or a revocation can
\* change at any time. Every send asks first: the live push, the replay and
\* the sweep. A send the gate refuses sends nothing and leaves nothing owed:
\* it clears its own marker generation. A grant of `share` owes the document
\* a judgement, which offers its heads again as a new head is offered.
\* Never: a live write that committed reported as undurable (#2902, #2791),
\* a live head neither delivered nor held by a marker while the peer holds
\* share, or a send to a peer that did not hold share when it was decided.
\* Heads are numbered by commit: a later head descends from every earlier one,
\* so delivering head n delivers every head before it too.
\* Rust: crates/engine/storage/src/stores/peerstore.rs register_scope_marker
\* (the live path behind observe_push_head_with_generation, which maps
\* ReplayMarkerWrite::Superseded to its own generation) and
\* RegisterScopeMarkerAttempt; crates/database/db/src/merge/push_docs.rs
\* push_existing_docs_with_config_and_allowlist (observe_push_head_for_incarnation,
\* then complete_retry_scope after checking the heads it sent are current, or
\* persist_owned_replay_failures through refresh_replay_failure_with_generation
\* when they changed);
\* crates/database/p2p/src/sync/coordinator/push_worker.rs run_push_job (the
\* live ack, fenced by is_whole_frontier on both the current and the retired
\* branch) and report_push_ack; crates/engine/storage/src/stores/peerstore.rs
\* Attempt::CompleteMarker (the clear, fenced by the job's marker generation).
\* The share gate:
\*   crates/database/p2p/src/sync/coordinator/push_worker.rs run_push_job,
\*     report_not_shared (the live push: a peer without share is sent nothing
\*     and the job's marker is cleared)
\*   crates/database/db/src/merge/push_docs.rs push_existing_docs_owned, retry_doc
\*     (the replay and the retry clear their marker at its generation)
\*   crates/database/db/src/merge/push_docs_share.rs SendCheck::allows (their gate)
\*   crates/database/db/src/access/documents/offer.rs offer_again (a change in
\*     the log that owes the document a judgement offers its heads again)
\* A peer that has not proved its identity stays owed; that case is the plain
\* failure path here.
EXTENDS Naturals
\* LiveMode: "covered" treats a superseded live write as owed by the newer
\* marker (the design); "fail" reports it undurable (main before #2902).
\* Fence: a live acknowledgement clears the marker only at its own generation.
\* HeadFence: a live acknowledgement is sent only if the head it delivered was
\* still the whole frontier when its push landed (FALSE is the retired
\* branch on main, which acked on the generation alone).
\* DeferMode: "fenced" refreshes only the replay's own marker generation (the
\* design); "recreate" writes a new marker even when a live acknowledgement
\* cleared or replaced the replay's marker, delaying a delivered write.
\* ReplayOrder: "write-first" registers the replay marker before reading heads
\* (the design); "read-first" reads a stale replay-wide snapshot before
\* registering, delaying a live head that lands in between.
\* ShareGate: every send asks whether the peer holds share (FALSE sends anyway).
\* Reoffer: a grant of share offers the document's heads again (FALSE offers
\* nothing, so a head refused before the grant is never sent).
\* MaxShareFlips: how many grants and revocations of share happen, at most.
CONSTANTS LiveMode, Fence, HeadFence, DeferMode, ReplayOrder, ShareGate, Reoffer, MaxShareFlips
\* The two live writers.
W == {1, 2}
\* next: the shared marker-generation allocator.
\* heads: the newest committed head, 0 before any live write commits.
\* delivered: the newest head the peer holds, 0 for none.
\* marker: the document's marker generation, 0 when none.
\* live[w]: writer w's step; ver[w] the head it committed; liveGen[w] its
\*   generation; front[w] whether its head was the whole frontier when its
\*   push landed.
\* replay: the replay's step; rHeads the heads it read; rGen its generation;
\* deferredAcked whether a stale replay deferred a failure after the current
\*   heads had already landed.
\* shared: the peer holds share on the document in the sender's log.
\* flips: how many grants and revocations of share have happened.
\* sentUnshared: a send went out while the peer did not hold share.
VARIABLES next, heads, delivered, marker, live, ver, liveGen, front, replay, rHeads, rGen,
          deferredAcked, shared, flips, sentUnshared
\* Every variable, for stuttering steps.
vars == <<next, heads, delivered, marker, live, ver, liveGen, front, replay, rHeads, rGen,
         deferredAcked, shared, flips, sentUnshared>>
\* The variables only the replay changes.
replayVars == <<replay, rHeads, rGen, deferredAcked>>
\* The share state, changed only by grants and revocations and by sends.
shareVars == <<shared, flips, sentUnshared>>
\* Whether the gate refuses a send now.
Refused == ShareGate /\ ~shared

\* The larger of two numbers: delivering an older head after a newer one
\* leaves the peer at the newer.
Max(a, b) == IF a > b THEN a ELSE b

\* Nothing committed, nothing marked, every writer and the replay idle.
Init == /\ next = 0 /\ heads = 0 /\ delivered = 0 /\ marker = 0
        /\ live = [w \in W |-> "idle"] /\ ver = [w \in W |-> 0]
        /\ liveGen = [w \in W |-> 0]
        /\ front = [w \in W |-> FALSE]
        /\ replay = "idle" /\ rHeads = 0 /\ rGen = 0 /\ deferredAcked = FALSE
        /\ shared \in BOOLEAN /\ flips = 0 /\ sentUnshared = FALSE

\* Writer w commits the next head.
LiveCommit(w) ==
  /\ live[w] = "idle"
  /\ heads' = heads + 1
  /\ ver' = [ver EXCEPT ![w] = heads + 1]
  /\ live' = [live EXCEPT ![w] = "alloc"]
  /\ UNCHANGED <<next, delivered, marker, liveGen, front>> /\ UNCHANGED replayVars /\ UNCHANGED shareVars

\* Writer w's registration allocates its generation outside its transaction.
LiveAlloc(w) ==
  /\ live[w] = "alloc"
  /\ next' = next + 1
  /\ liveGen' = [liveGen EXCEPT ![w] = next + 1]
  /\ live' = [live EXCEPT ![w] = "write"]
  /\ UNCHANGED <<heads, delivered, marker, ver, front>> /\ UNCHANGED replayVars /\ UNCHANGED shareVars

\* Writer w's registration transaction: it writes its marker unless a newer
\* generation holds the scope. Superseded, the design counts it as owed by
\* that marker and pushes anyway at its own generation; main failed it.
LiveWrite(w) ==
  /\ live[w] = "write"
  /\ IF marker > liveGen[w]
     THEN /\ live' = [live EXCEPT ![w] = IF LiveMode = "covered" THEN "pushing" ELSE "failed"]
          /\ UNCHANGED marker
     \* Not superseded: the marker is this writer's, and its push goes out.
     ELSE /\ marker' = liveGen[w]
          /\ live' = [live EXCEPT ![w] = "pushing"]
  /\ UNCHANGED <<next, heads, delivered, ver, liveGen, front>> /\ UNCHANGED replayVars /\ UNCHANGED shareVars

\* Writer w's push lands with its head, and the worker reads the document's
\* heads (is_whole_frontier) outside any transaction.
LiveDeliver(w) ==
  /\ live[w] = "pushing"
  /\ ~Refused
  /\ delivered' = Max(delivered, ver[w])
  /\ front' = [front EXCEPT ![w] = (heads = ver[w])]
  /\ live' = [live EXCEPT ![w] = "landed"]
  /\ sentUnshared' = (sentUnshared \/ ~shared)
  /\ UNCHANGED <<next, heads, marker, ver, liveGen>> /\ UNCHANGED replayVars
  /\ UNCHANGED <<shared, flips>>

\* Writer w's push is refused for want of share: nothing is sent, and the
\* worker clears the marker at its own generation, so nothing is owed.
LiveRetire(w) ==
  /\ live[w] = "pushing"
  /\ Refused
  /\ live' = [live EXCEPT ![w] = "retired"]
  /\ marker' = IF marker = liveGen[w] THEN 0 ELSE marker
  /\ UNCHANGED <<next, heads, delivered, ver, liveGen, front>> /\ UNCHANGED replayVars
  /\ UNCHANGED shareVars

\* Writer w's ack, in a later transaction. With the head fence it is sent only
\* if its head was the whole frontier; with the generation fence it clears the
\* marker only at its own generation, and without it whatever marker is there.
LiveAck(w) ==
  /\ live[w] = "landed"
  /\ live' = [live EXCEPT ![w] = "acked"]
  /\ marker' = IF (front[w] \/ ~HeadFence) /\ (marker = liveGen[w] \/ ~Fence)
               THEN 0 ELSE marker
  /\ UNCHANGED <<next, heads, delivered, ver, liveGen, front>> /\ UNCHANGED replayVars /\ UNCHANGED shareVars

\* Writer w's push is lost; only a marker can bring its head back.
LiveLost(w) ==
  /\ live[w] = "pushing"
  /\ live' = [live EXCEPT ![w] = "lost"]
  /\ UNCHANGED <<next, heads, delivered, marker, ver, liveGen, front>> /\ UNCHANGED replayVars /\ UNCHANGED shareVars

\* The replay's generation, allocated outside its transaction. The design
\* allocates from idle before reading; the retired order allocates only after
\* it has recorded its snapshot.
ReplayAlloc == /\ ((ReplayOrder = "write-first" /\ replay = "idle")
                  \/ (ReplayOrder = "read-first" /\ replay = "read"))
               /\ next' = next + 1 /\ rGen' = next + 1 /\ replay' = "alloc"
               /\ UNCHANGED <<heads, delivered, marker, live, ver, liveGen, front, rHeads>> /\ UNCHANGED deferredAcked
               /\ UNCHANGED shareVars

\* A newer marker already owes the document, so the replay moves on. Otherwise
\* the replay registers its marker before reading the heads.
ReplayWrite == /\ replay = "alloc"
               /\ IF marker > rGen
                  THEN /\ replay' = "done" /\ UNCHANGED marker
                  ELSE /\ marker' = rGen
                       /\ replay' = IF ReplayOrder = "write-first" THEN "read" ELSE "pushing"
               /\ UNCHANGED <<next, heads, delivered, live, ver, liveGen, front, rHeads, rGen>> /\ UNCHANGED deferredAcked
               /\ UNCHANGED shareVars

\* The design reads the document's heads after registering its marker. The
\* retired read-first order reads before allocation and enters this step from
\* its earlier read.
ReplayRead ==
  \/ /\ ReplayOrder = "write-first" /\ replay = "read"
     /\ rHeads' = heads /\ replay' = "pushing"
     /\ UNCHANGED <<next, heads, delivered, marker, live, ver, liveGen, front, rGen>> /\ UNCHANGED deferredAcked
     /\ UNCHANGED shareVars
  \/ /\ ReplayOrder = "read-first" /\ replay = "idle"
     /\ rHeads' = heads /\ replay' = "read"
     /\ UNCHANGED <<next, heads, delivered, marker, live, ver, liveGen, front, rGen>> /\ UNCHANGED deferredAcked
     /\ UNCHANGED shareVars

\* The replay's push lands with the heads it read.
ReplayPush == /\ replay = "pushing"
              /\ ~Refused
              /\ delivered' = Max(delivered, rHeads) /\ replay' = "verify"
              /\ sentUnshared' = (sentUnshared \/ ~shared)
              /\ UNCHANGED <<next, heads, marker, live, ver, liveGen, front, rHeads, rGen>> /\ UNCHANGED deferredAcked
              /\ UNCHANGED <<shared, flips>>

\* The replay's send is refused for want of share: nothing is sent, and it
\* clears its own marker generation, so nothing is owed.
ReplayRetire == /\ replay = "pushing"
                /\ Refused
                /\ marker' = (IF marker = rGen THEN 0 ELSE marker) /\ replay' = "done"
                /\ UNCHANGED <<next, heads, delivered, live, ver, liveGen, front, rHeads, rGen>> /\ UNCHANGED deferredAcked
                /\ UNCHANGED shareVars

\* The replay checks the heads it sent are still current ...
ReplayVerify == /\ replay = "verify"
                /\ replay' = IF heads = rHeads THEN "complete" ELSE "defer"
                /\ UNCHANGED <<next, heads, delivered, marker, live, ver, liveGen, front, rHeads, rGen>> /\ UNCHANGED deferredAcked
                /\ UNCHANGED shareVars

\* ... then, in a later transaction, clears the marker at its own generation.
ReplayComplete == /\ replay = "complete"
                  /\ marker' = (IF marker = rGen THEN 0 ELSE marker) /\ replay' = "done"
                  /\ UNCHANGED <<next, heads, delivered, live, ver, liveGen, front, rHeads, rGen>> /\ UNCHANGED deferredAcked
                  /\ UNCHANGED shareVars

\* The replay landed older heads than the document now has. The fenced design
\* refreshes its marker only if the marker still belongs to this replay; a live
\* acknowledgement or newer live marker owns the failure. The recreate mode is
\* the retired failure path that always writes a new generation. deferredAcked
\* records the bad case where all current heads had already landed while the
\* defer step still wrote a marker, so a red configuration can show the
\* delivered write being parked for retry.
ReplayDefer == /\ replay = "defer"
               /\ next' = next + 1
               /\ replay' = "done"
               /\ marker' = IF (DeferMode = "fenced") /\ (marker # rGen)
                           THEN marker
                           ELSE next + 1
               /\ deferredAcked' = (delivered >= heads)
                                  /\ (DeferMode = "recreate" \/ marker = rGen)
               /\ UNCHANGED <<heads, delivered, live, ver, liveGen, front, rHeads, rGen>>
               /\ UNCHANGED shareVars

\* The retry sweep sends a marked scope's current heads and clears it. Refused
\* for want of share, it sends nothing and clears the marker all the same.
Sweep == /\ marker # 0
         /\ delivered' = (IF Refused THEN delivered ELSE Max(delivered, heads))
         /\ marker' = 0
         /\ sentUnshared' = (sentUnshared \/ (~Refused /\ ~shared))
         /\ UNCHANGED <<next, heads, live, ver, liveGen, front>> /\ UNCHANGED replayVars
         /\ UNCHANGED <<shared, flips>>

\* The document's owner grants or revokes the peer's share. A grant owes the
\* document a judgement, which offers the heads the peer does not hold again,
\* as a new head is: under a marker of a fresh generation.
FlipShare == /\ flips < MaxShareFlips
             /\ shared' = ~shared
             /\ flips' = flips + 1
             /\ IF ~shared /\ Reoffer /\ delivered < heads
                THEN /\ next' = next + 1 /\ marker' = next + 1
                ELSE UNCHANGED <<next, marker>>
             /\ UNCHANGED <<heads, delivered, live, ver, liveGen, front>> /\ UNCHANGED replayVars
             /\ UNCHANGED sentUnshared

\* Any writer's step, any replay step, the sweep, or a change of share, in
\* any order.
Next == \/ \E w \in W : LiveCommit(w) \/ LiveAlloc(w) \/ LiveWrite(w) \/ LiveDeliver(w) \/ LiveRetire(w) \/ LiveAck(w) \/ LiveLost(w)
        \/ ReplayRead \/ ReplayAlloc \/ ReplayWrite \/ ReplayPush \/ ReplayRetire \/ ReplayVerify \/ ReplayComplete \/ ReplayDefer
        \/ Sweep \/ FlipShare

\* Start from Init and take any steps.
Spec == Init /\ [][Next]_vars

\* A live write that committed is never reported as undurable.
INV_NoFalseFailure == \A w \in W : live[w] # "failed"
\* Once a live registration returns, its head is delivered or a marker holds
\* it, while the peer holds share; a peer without share is owed nothing.
INV_LiveOwed ==
  \A w \in W : live[w] \in {"pushing", "landed", "lost", "acked", "retired"} /\ delivered < ver[w] /\ shared
                => marker # 0
\* Nothing is sent to a peer that did not hold share when the send was decided.
INV_SentOnlyWithShare == ~sentUnshared
\* A stale replay must not create a retry after every current head has landed.
INV_NoDeferredDelivered == ~deferredAcked
=============================================================================
