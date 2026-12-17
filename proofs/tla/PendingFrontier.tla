------------------------- MODULE PendingFrontier -------------------------
\* Two ordinary documents have room to index two missing blocks each.
\* A successful rebuild takes the lowest missing CIDs. An intermediate
\* arrival instead keeps other resident links and adds its children in
\* link order until the window fills. An omitted link or an unreadable
\* refill keeps the root eligible for another check. A child can also land
\* after its absence was sampled but before the next window indexes it. An
\* admission miss probes the offered document's bounded window for a stored
\* link before trusting it as exhaustive. Deliveries here name their own
\* document; PendingFrontierProbe checks scope selection and waiter races.
\*
\* Separately, before those deliveries, one dispatch reaches its document-head
\* lookup. It must return the source reservation before that wait. The first
\* request uses one opening walk, and can consider the peer that advertised
\* only a missing block outside the window. The peer is a candidate, not a
\* guarantee of service. The later deliveries do not model provider retries.
\*
\* Rust: crates/database/p2p/src/sync/manager/pending.rs insert, replace_missing,
\* replace_missing_omitting, advance_waiters (empty window triggers refill);
\* manager/process/pending_dag.rs retry_pending_dag (failed read keeps root and
\* uncertainty), awaits_block (an unindexed dependency is still eligible);
\* manager/process/pushlog.rs process_block_inner (the dependency check follows
\* CID verification; only ordinary valid arrivals are modeled here).
\* sync/replication/handlers.rs handle_dag_needs_fetch (release before
\* document_haves; legacy sourceless dispatch uses the walk to find providers);
\* sync/coordinator/dag_fetcher.rs poll_fetch_dag and dag_context.rs providers_for,
\* with_discovered_provider (opening walk supplies live candidates before request).
\* Only the valid fixed fanout, one transient fault, one racing block-sync
\* delivery and one opening request are modeled. Successful deliveries are
\* supplied under fairness; merge and network retry policies are outside the model.
EXTENDS Naturals, FiniteSets, Sequences

\* Each RED run plants one named broken rule. Green uses "none".
CONSTANT Bug

Roots == {"A", "B"} \* Two independent registrations at full root capacity.
InitialMissing(r) == IF r = "A" THEN {2, 6} ELSE 7..9
Blocks(r) == IF r = "A" THEN {1, 2, 4, 5, 6} ELSE 7..9
Children(cid) == CASE cid = 2 -> <<4, 1>>
                   [] cid = 4 -> <<5>>
                   [] OTHER -> <<>>
WindowLimit == 2
RootMarker == 0 \* An unresolved read names the root as a retry marker, not an absent field.
LiveEvidence == {9} \* A connected peer advertises only B's last field block.

\* The numbers stand for CID order, independent of link discovery order.
Prefix(missing) ==
  {cid \in missing : Cardinality({earlier \in missing : earlier < cid}) < WindowLimit}

VARIABLES
  absent,     \* The missing links reachable from the stored part of each DAG.
  resident,   \* Each root's resident window; not a complete statement of absence.
  omitted,    \* Whether another arriving CID may need a full check.
  uncertain,  \* Whether the most recent full read could not decide.
  rebuilt,    \* Whether the last window update was a successful full rebuild.
  faultUsed,  \* A transient fault is allowed once so the recovery check can finish.
  discovering, \* A's arrival of 2 sampled both children absent but has not published.
  childRaced,  \* 4 was stored and notified before publication could index it.
  phase,      \* This dispatch's progress to its first request.
  reserved,   \* Whether this dispatch still has the clock's source reservation.
  walks,      \* The opening DAG walks before the first request.
  candidates  \* The CIDs whose live evidence was considered for the first request.

windows == <<absent, resident, omitted, uncertain, rebuilt, faultUsed, discovering, childRaced>>
fetch == <<phase, reserved, walks, candidates>> \* Dispatch-side state.
vars == <<absent, resident, omitted, uncertain, rebuilt, faultUsed,
          discovering, childRaced, phase, reserved, walks, candidates>>

\* Both heads have arrived but their directly linked blocks have not.
Init ==
  /\ absent = [r \in Roots |-> InitialMissing(r)]
  /\ resident = [r \in Roots |-> IF Bug = "unbounded" THEN absent[r] ELSE Prefix(absent[r])]
  /\ omitted = [r \in Roots |-> Cardinality(absent[r]) > WindowLimit]
  /\ uncertain = [r \in Roots |-> FALSE] \* The initial walks succeeded.
  /\ rebuilt = [r \in Roots |-> TRUE]
  /\ faultUsed = FALSE \* A later refill can be inconclusive.
  /\ discovering = FALSE
  /\ childRaced = FALSE
  /\ phase = "dispatched" \* The clock has handed off one fetch for B.
  /\ reserved = TRUE \* The clock takes the source's reservation on dispatch.
  /\ walks = 0 \* No fetch walk since dispatch.
  /\ candidates = {} \* Nothing asked yet.

\* A stale indexed link is a stored block whose subtree has not yet appeared
\* in the window. Like an omission, this prompts a full dependency check.
Stale(r) == resident[r] \ absent[r]
CanCheck(r, cid) ==
  \/ cid \in resident[r]
  \/ /\ Bug # "onlyResident"
     /\ (omitted[r] \/ (Stale(r) # {} /\ Bug # "noPublicationCheck"))

\* Only a resident arrival advances the window. If it leaves the window
\* empty, fold the successful full rebuild into that delivery.
Deliver(r, cid) ==
  /\ phase = "request" \* Keep the initial dispatch's evidence fixed for this example.
  /\ ~uncertain[r] \* The unresolved read has its own recovery step below.
  /\ cid # 2 /\ (~discovering \/ r # "A") \* A's intermediate arrival is split below.
  /\ cid \in absent[r] \* The arrival is a genuine dependency at capacity.
  /\ CanCheck(r, cid)
  /\ LET tracked == cid \in resident[r]
         kept == resident[r] \ {cid}
         links == Children(cid)
         free == WindowLimit - Cardinality(kept)
         revealed == {links[i] : i \in DOMAIN links}
         left == (absent[r] \ {cid}) \cup revealed
         advanced == kept \cup {links[i] : i \in ((1..free) \cap DOMAIN links)}
         rebuild == tracked /\ advanced = {}
       IN
         /\ absent' = [absent EXCEPT ![r] = left]
         /\ resident' = [resident EXCEPT ![r] =
                           IF rebuild /\ Bug # "noRefill" THEN Prefix(left)
                           ELSE IF tracked THEN advanced ELSE @]
         /\ omitted' = [omitted EXCEPT ![r] =
                          IF rebuild THEN Cardinality(left) > WindowLimit
                          ELSE @ \/ (tracked /\ Len(links) > free /\ Bug # "forgetSkipped")]
         /\ rebuilt' = [rebuilt EXCEPT ![r] = rebuild]
  /\ UNCHANGED <<uncertain, faultUsed, discovering, childRaced, fetch>>

\* Store A's intermediate block and sample its absent children without yet
\* changing any waiters. Block 4 can now land via a separate block-sync request
\* even though the window does not yet name it; its notification finds no waiter.
DiscoverA ==
  /\ phase = "request" /\ 2 \in absent["A"]
  /\ discovering' = TRUE
  /\ absent' = [absent EXCEPT !["A"] = (@ \ {2}) \cup {4, 1}]
  /\ rebuilt' = [rebuilt EXCEPT !["A"] = FALSE]
  /\ UNCHANGED <<resident, omitted, uncertain, faultUsed, childRaced, fetch>>

ArriveRacingChild ==
  /\ discovering /\ 4 \in absent["A"]
  /\ absent' = [absent EXCEPT !["A"] = (@ \ {4}) \cup {5}]
  /\ childRaced' = TRUE
  /\ UNCHANGED <<resident, omitted, uncertain, rebuilt, faultUsed, discovering, fetch>>

PublishA ==
  /\ discovering
  /\ discovering' = FALSE
  /\ LET kept == resident["A"] \ {2}
         links == Children(2) \* The result sampled before 4 could race.
         free == WindowLimit - Cardinality(kept)
       IN
         /\ resident' = [resident EXCEPT !["A"] =
                          kept \cup {links[i] : i \in ((1..free) \cap DOMAIN links)}]
         /\ omitted' = [omitted EXCEPT !["A"] =
                         @ \/ (Len(links) > free /\ Bug # "forgetSkipped")]
  /\ UNCHANGED <<absent, uncertain, rebuilt, faultUsed, childRaced, fetch>>

\* A clock retry ultimately reconciles a missed notification even if a stale
\* waiter would otherwise prevent the window from emptying.
RefillStale ==
  /\ ~discovering /\ childRaced /\ 4 \in resident["A"]
  /\ resident' = [resident EXCEPT !["A"] = Prefix(absent["A"])]
  /\ omitted' = [omitted EXCEPT !["A"] = Cardinality(absent["A"]) > WindowLimit]
  /\ rebuilt' = [rebuilt EXCEPT !["A"] = TRUE]
  /\ UNCHANGED <<absent, uncertain, faultUsed, discovering, childRaced, fetch>>

\* A valid resident leaf arrives but the receiver cannot establish what is left.
\* The root stays pending and asks the store again later, rather than claiming
\* every absent dependency has already been named.
RefillFault(cid) ==
  /\ phase = "request" /\ ~faultUsed \* Allow the transient fault once.
  /\ resident["B"] = {cid} /\ cid \in absent["B"]
  /\ absent' = [absent EXCEPT !["B"] = @ \ {cid}]
  /\ faultUsed' = TRUE
  /\ uncertain' = [uncertain EXCEPT !["B"] = TRUE]
  /\ resident' = [resident EXCEPT !["B"] = {RootMarker}]
  /\ omitted' = [omitted EXCEPT !["B"] = Bug # "forgetUnknown"]
  /\ rebuilt' = [rebuilt EXCEPT !["B"] = FALSE]
  /\ UNCHANGED <<discovering, childRaced, fetch>>

\* A later successful full read recovers the exact next window.
Heal ==
  /\ uncertain["B"] \* Only B can have the transient fault in this model.
  /\ uncertain' = [uncertain EXCEPT !["B"] = FALSE]
  /\ resident' = [resident EXCEPT !["B"] = Prefix(absent["B"])]
  /\ omitted' = [omitted EXCEPT !["B"] = Cardinality(absent["B"]) > WindowLimit]
  /\ rebuilt' = [rebuilt EXCEPT !["B"] = TRUE]
  /\ UNCHANGED <<absent, faultUsed, discovering, childRaced, fetch>>

\* The head lookup may suspend. A clock reservation must already be free.
BeginHeadWait ==
  /\ phase = "dispatched" \* Start handling the event sent by the clock.
  /\ phase' = "headWait" \* Stop at the point the local head read can suspend.
  /\ reserved' = IF Bug = "heldAtHeadWait" THEN reserved ELSE FALSE
       \* With the bug the reservation is still held while suspended.
  /\ UNCHANGED <<windows, walks, candidates>> \* No missing-link walk is needed here.

\* Once the head read returns, the fetch's opening walk gets a fresh answer.
OpeningWalk ==
  /\ phase = "headWait" \* The local head read has returned.
  /\ phase' = "walked" \* The fetch knows all missing CIDs for this request.
  /\ reserved' = FALSE \* Even the broken handler returns the permit before walking.
  /\ walks' = IF Bug = "twoWalks" THEN 2 ELSE 1 \* The bug ran a separate discovery walk.
  /\ UNCHANGED <<windows, candidates>> \* Nothing has been requested or delivered yet.

\* The first request can use candidates evidenced by any CID from the full walk.
Request ==
  /\ phase = "walked" \* Use the result just obtained, not the dispatch snapshot.
  /\ phase' = "request" \* This is the boundary counted by the gated crate test.
  /\ candidates' = LiveEvidence \cap (IF Bug = "residentProviders"
                                     THEN resident["B"] ELSE absent["B"])
       \* The broken lookup ignores the peer whose only evidence is off-window.
  /\ UNCHANGED <<windows, reserved, walks>> \* The later network attempt has its own permit.

\* Readiness here means the receiver knows that the whole DAG arrived.
Ready(r) == absent[r] = {} /\ resident[r] = {} /\ ~uncertain[r]

\* Once both documents are ready the model can safely rest.
Settled ==
  /\ \A r \in Roots : Ready(r) \* Both full DAGs have been accounted for.
  /\ UNCHANGED vars \* No additional delivery or fetch is needed.

\* Choose one action at a time so either document can refill first.
Next == BeginHeadWait \/ OpeningWalk \/ Request \/ Heal \/ Settled
        \/ DiscoverA \/ ArriveRacingChild \/ PublishA \/ RefillStale
        \/ (\E r \in Roots : \E cid \in Blocks(r) : Deliver(r, cid))
        \/ (\E cid \in Blocks("B") : RefillFault(cid))

\* Fairness asks for an enabled step eventually, not a bound on network time.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* The window is bounded. A stale resident is either the arrival whose
\* advance is still unwritten, or a child whose arrival raced publication.
INV_Window ==
  \A r \in Roots : Cardinality(resident[r]) <= WindowLimit
                 /\ (~uncertain[r] =>
                       Stale(r) \subseteq
                         IF r = "A" THEN (IF discovering THEN {2} ELSE {})
                                      \cup (IF childRaced THEN {4} ELSE {})
                         ELSE {})
                 /\ (rebuilt[r] => resident[r] = Prefix(absent[r]))

\* Any genuine absent dependency is eligible for a check, even at capacity.
INV_DependencyAskable ==
  \A r \in Roots : \A cid \in absent[r] : CanCheck(r, cid)

\* The lost notification cannot make 4's child ineligible after publication,
\* even if the whole sampled window fit and there is no omission flag.
INV_PublicationRaceAskable ==
  (childRaced /\ ~discovering /\ 5 \in absent["A"]) => CanCheck("A", 5)

\* An unresolved read keeps its retry marker and is not an exhaustive result.
INV_Uncertain ==
  \A r \in Roots : uncertain[r] => resident[r] = {RootMarker} /\ omitted[r]

\* A dispatch's reservation is already free when the document-head read waits.
INV_WaitWithoutReservation == phase = "headWait" => ~reserved

\* At the first request, discovery and fetch used exactly one opening walk.
INV_FirstRequestWalksOnce == phase = "request" => walks = 1

\* At the first request, the only evidenced peer is a candidate, even off-window.
\* The variable is frozen at that request while later deliveries proceed.
INV_OffWindowProvider == phase = "request" => candidates = LiveEvidence

\* With the modeled deliveries and one recoverable read fault, both roots finish.
LIVE_RefillCompletes == <>(\A r \in Roots : Ready(r))

=============================================================================
