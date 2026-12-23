---- MODULE ViewPushRetry ----
\* THE STORY. A sender node keeps one group of a view and has one replicator
\* peer. Each time it commits a version of the group, in the generation it
\* serves or in the one it is building (a refresh under the same definition,
\* or an activation of a new one), it first registers the retry marker
\* /rep/retry/view/[peer]/[view]/[group] and then pushes the version direct
\* to the replicator. A registration stamps the marker with a fresh
\* generation (marker_generation); a later answer clears the marker only if
\* it still holds that generation (compare-delete), so an old answer never
\* clears a newer obligation.
\*
\* The replicator answers each version it is sent:
\*   - it takes it (or already holds it, unless it maintains the view):
\*     delivered;
\*   - ViewNotSyncable: the view is not eligible for sync on the replicator;
\*   - ViewMaintainedHere: the replicator maintains the view, and so takes no
\*     other node's versions of it until admission on maintaining nodes is
\*     built; it refuses every direct push of the view, even of a version it
\*     already holds as a head;
\*   - ViewDefinitionNotServed: the replicator neither serves nor builds the
\*     version's definition;
\*   - ViewBlockInvalid: the version's header or one of its items is invalid.
\* When more than one applies, the first in that order is the answer. All four
\* refusals are final: the sender counts the refusal
\* (defradb.view.push.refused) and takes it as an acknowledgement. Or the
\* attempt fails on the way: a transport failure or backpressure, transient:
\* the marker stays.
\*
\* A large version is answered once its header is taken, before its items are
\* fetched, so the sender never learns that one of them is invalid: to the
\* sender that is a delivery, and the receiver drops the version by itself
\* (ViewPush).
\*
\* An acknowledgement (a delivery or a final refusal) clears the marker only
\* if the marker still holds the attempt's generation AND the attempt carried
\* every current head of the group. A group can have two heads at once: one
\* in the serving generation and one in the building generation, or two
\* competing heads in one generation. Their pushes are separate attempts
\* under one marker, and the answer to one says nothing about the other.
\*
\* While a marker stands, the retry sweep replays it: it sends every current
\* head of the group in the serving generation and, while one exists, the
\* building generation, never the version that failed. A replay that finds
\* no head in either (the group ended and a rebuild wrote nothing for it)
\* clears the marker. Meanwhile the replicator's eligibility and served
\* definitions can change, and the sender can switch generations, between a
\* push and its replay.
\*
\* A DESIGN ERROR THIS MODEL FOUND. #3647 says a delivery clears the group's
\* marker, with the document push's compare-delete on its generation. With
\* two heads that loses a failure: the serving head v1 is pushed (marker
\* generation 1), the rebuild commits v2 in the building generation and
\* pushes it (generation 2), v2 is delivered and clears generation 2, then
\* v1's push fails: the marker it would refresh is gone, and v1, still the
\* serving head, never reaches the replicator. A document push does not have
\* this hole because a later head links the earlier ones; a group version
\* does not link the other generation's head or a competing head. The fix,
\* modelled as GREEN (AckCovers): an answer clears the marker only when the
\* attempt carried every current head of the group; otherwise the marker
\* stays and the next replay sends them all. Red_AckClearsAll is the design
\* as written.
\*
\* WHAT MUST NEVER HAPPEN. A current head the replicator neither holds nor
\* finally refused, with nothing on its way and no marker for the group: a
\* transient failure forgotten (INV_NothingForgotten).
\* WHAT MUST HAPPEN (under eventual connectivity: transient failures are
\* finitely many, and the sweep and the replicator's answers are fair):
\*   - the marker is eventually cleared for good (PROP_MarkerSettles): a
\*     refused push, or a group with no head, is never retried forever;
\*   - the replicator eventually holds every current head it does not refuse,
\*     or the sender holds a marker (PROP_HeadsReachReceiver).
\* The marker is cleared only by an acknowledgement (a delivery or a final
\* refusal) or a replay that finds no head: no other step clears it.
\*
\* RUST CORRESPONDENCE. The retry sweep and the failure recorder are
\* crates/surfaces/p2p-adapter/src/retry.rs run_retry_pass and
\* spawn_failure_recorder (record_failure keeps a transient failure's marker),
\* the marker is a planned view arm beside the per-document ScopeRecord of
\* crates/engine/storage/src/stores/peerstore/scope_batch.rs (record_scopes,
\* compare-delete on marker_generation, as RetryMarkerGeneration.tla models),
\* the refusals are the variants ViewNotSyncable, ViewMaintainedHere,
\* ViewDefinitionNotServed and ViewBlockInvalid of crates/database/p2p/src/sync/receive_gate.rs
\* ArrivalRefusal, counted by crates/surfaces/p2p-adapter/src/view_push/refusals.rs
\* ViewPushRefusals::record. Planned, as modules not yet written: p2p-adapter
\* retry::view replay_view_group (Replay: the heads of the serving and
\* building generations, and the AckCovers check on an answer), and a view
\* arm of crates/database/p2p/src/sync/coordinator/push_worker.rs
\* run_push_job (Commit*, Answer, Fail).

\* Integers for counters, FiniteSets for set sizes.
EXTENDS Integers, FiniteSets

\* How many versions the sender writes at most (versions are 1..MaxV).
CONSTANTS MaxV
\* How many generation builds the sender can start.
CONSTANTS MaxBuilds
\* How many transient failures can happen in all (eventual connectivity).
CONSTANTS MaxFails
\* How many times the replicator's eligibility or definitions can change.
CONSTANTS MaxRChanges
\* The bug switches. GREEN sets each to its correct value; each RED breaks one.
\* NotServedFinal: ViewDefinitionNotServed is a final refusal.
CONSTANTS NotServedFinal
\* BadVs: the versions whose blocks the replicator finds invalid.
CONSTANTS BadVs
\* InvalidFinal: ViewBlockInvalid is a final refusal (RED: taken as transient).
CONSTANTS InvalidFinal
\* KeepOnTransient: a transient failure keeps the marker (refreshing it only
\* while it still holds the attempt's generation, as a document push does).
CONSTANTS KeepOnTransient
\* AckCovers: an acknowledgement clears the marker only when the attempt
\* carried every current head of the group, in both generations. FALSE is
\* the design as written in #3647 (any delivery clears the marker), a RED.
CONSTANTS AckCovers
\* ReplaySends: what a replay sends: "Heads" (the design: every head of the
\* serving and building generations), "Serving" (RED: the serving
\* generation's heads only), "Failed" (RED: the version that failed).
CONSTANTS ReplaySends
\* NoHeadClears: a replay that finds no head clears the marker.
CONSTANTS NoHeadClears
\* RMaintains: the replicator maintains the view (it holds every source and
\* writes the view itself), so it answers every push ViewMaintainedHere.
CONSTANTS RMaintains
\* MaintainedFinal: ViewMaintainedHere is a final refusal (RED: taken as transient).
CONSTANTS MaintainedFinal

\* The switches hold sensible values.
ASSUME /\ NotServedFinal \in BOOLEAN /\ InvalidFinal \in BOOLEAN /\ KeepOnTransient \in BOOLEAN /\ AckCovers \in BOOLEAN
       /\ ReplaySends \in {"Heads", "Serving", "Failed"} /\ NoHeadClears \in BOOLEAN
       /\ RMaintains \in BOOLEAN /\ MaintainedFinal \in BOOLEAN

\* The versions the sender can write.
Versions == 1..MaxV
\* The view definitions: A is active at the start, B can be activated.
Defs == {"A", "B"}
\* What the replicator can serve or build: one definition, or both while switching.
RDefChoices == {{"A"}, {"B"}, {"A", "B"}}
\* The marker generations: one per registration, that is one per commit.
Gens == 1..MaxV
\* An attempt: the versions sent together and the marker generation it runs under.
Attempts == [vs : SUBSET Versions, gen : Gens]

VARIABLES
  nextV,       \* the next version the sender writes
  serv,        \* the serving generation: [heads, def]
  bld,         \* the building generation: [on, heads, def]
  defOf,       \* defOf[v]: the definition version v was written under ("" before)
  builds,      \* how many builds have started
  marker,      \* the retry marker's generation (0: no marker)
  genNext,     \* the next fresh marker generation (the allocator)
  inflight,    \* the attempts on their way to the replicator
  failedV,     \* the last version whose attempt failed (read only by the "Failed" RED)
  fails,       \* transient failures so far
  rHeld,       \* the versions the replicator holds
  rEligible,   \* the view is eligible for sync on the replicator
  rDefs,       \* the definitions the replicator serves or builds
  rChanges,    \* changes to the replicator's eligibility or definitions so far
  refusedVs    \* versions the replicator finally refused (and the sender counted)

\* Every variable, for stuttering and fairness.
vars == <<nextV, serv, bld, defOf, builds, marker, genNext, inflight, failedV, fails,
          rHeld, rEligible, rDefs, rChanges, refusedVs>>

\* The group's current heads, in the serving and (while one runs) building generations.
CurHeads == serv.heads \cup (IF bld.on THEN bld.heads ELSE {})

\* Every variable holds a value of its kind.
TypeOK ==
  /\ nextV \in 1..(MaxV + 1)                                        \* next version
  /\ serv \in [heads : SUBSET Versions, def : Defs]                 \* serving generation
  /\ bld \in [on : BOOLEAN, heads : SUBSET Versions, def : Defs]    \* building generation
  /\ defOf \in [Versions -> Defs \cup {""}]                         \* version definitions
  /\ builds \in 0..MaxBuilds                                        \* builds started
  /\ marker \in 0..MaxV                                             \* marker generation
  /\ genNext \in 1..(MaxV + 1)                                      \* allocator
  /\ inflight \subseteq Attempts                                    \* attempts in flight
  /\ failedV \in 0..MaxV                                            \* last failed version
  /\ fails \in 0..MaxFails                                          \* failures so far
  /\ rHeld \subseteq Versions                                       \* replicator holds
  /\ rEligible \in BOOLEAN                                          \* replicator eligibility
  /\ rDefs \in RDefChoices                                          \* replicator definitions
  /\ rChanges \in 0..MaxRChanges                                    \* replicator changes
  /\ refusedVs \subseteq Versions                                   \* refused versions

\* At the start the sender serves definition A with no version yet, and the
\* replicator serves A and holds the view eligible.
Init ==
  /\ nextV = 1                                               \* nothing written
  /\ serv = [heads |-> {}, def |-> "A"]                       \* serving A, no head
  /\ bld = [on |-> FALSE, heads |-> {}, def |-> "A"]          \* no build
  /\ defOf = [v \in Versions |-> ""]                          \* no definitions yet
  /\ builds = 0                                               \* no build started
  /\ marker = 0                                               \* no marker
  /\ genNext = 1                                              \* no generation used
  /\ inflight = {}                                            \* nothing sent
  /\ failedV = 0                                              \* nothing failed
  /\ fails = 0                                                \* no failure
  /\ rHeld = {}                                               \* replicator holds nothing
  /\ rEligible = TRUE                                         \* eligible there
  /\ rDefs = {"A"}                                            \* serving A there
  /\ rChanges = 0                                             \* no change yet
  /\ refusedVs = {}                                           \* nothing refused

\* Registering the marker for version v's push and sending it: the marker
\* takes a fresh generation, and the push goes out under it.
Push(v) ==
  /\ marker' = genNext                                        \* marker registered first
  /\ genNext' = genNext + 1                                   \* the generation is used
  /\ inflight' = inflight \cup {[vs |-> {v}, gen |-> genNext]} \* then the push is sent

\* The sender commits a version in the serving generation: it replaces the
\* heads (it supersedes them) or joins them (two writers' versions compete).
CommitServing(replace) ==
  /\ nextV <= MaxV                                                         \* versions remain
  /\ serv' = [serv EXCEPT !.heads = IF replace THEN {nextV} ELSE @ \cup {nextV}] \* new head
  /\ defOf' = [defOf EXCEPT ![nextV] = serv.def]                           \* its definition
  /\ nextV' = nextV + 1                                                    \* one more written
  /\ Push(nextV)                                                           \* pushed at commit
  /\ UNCHANGED <<bld, builds, failedV, fails, rHeld, rEligible, rDefs, rChanges,
                 refusedVs>>                                               \* nothing else

\* The rebuild commits a version in the building generation, superseding its head.
CommitBuilding ==
  /\ bld.on                                                                \* a build runs
  /\ nextV <= MaxV                                                         \* versions remain
  /\ bld' = [bld EXCEPT !.heads = {nextV}]                                 \* new head there
  /\ defOf' = [defOf EXCEPT ![nextV] = bld.def]                            \* its definition
  /\ nextV' = nextV + 1                                                    \* one more written
  /\ Push(nextV)                                                           \* pushed at commit
  /\ UNCHANGED <<serv, builds, failedV, fails, rHeld, rEligible, rDefs, rChanges,
                 refusedVs>>                                               \* nothing else

\* A build starts: a refresh (same definition) or an activation (the other one).
StartBuild(d) ==
  /\ ~bld.on                                                               \* none running
  /\ builds < MaxBuilds                                                    \* builds remain
  /\ bld' = [on |-> TRUE, heads |-> {}, def |-> d]                         \* a new empty generation
  /\ builds' = builds + 1                                                  \* one more build
  /\ UNCHANGED <<nextV, serv, defOf, marker, genNext, inflight, failedV, fails, rHeld,
                 rEligible, rDefs, rChanges, refusedVs>>      \* nothing else

\* The build completes and becomes the serving generation, with whatever
\* heads it wrote for the group: none if the rebuild produced no output.
Switch ==
  /\ bld.on                                                                \* a build runs
  /\ serv' = [heads |-> bld.heads, def |-> bld.def]                        \* it is served
  /\ bld' = [bld EXCEPT !.on = FALSE, !.heads = {}]                        \* no build now
  /\ UNCHANGED <<nextV, defOf, builds, marker, genNext, inflight, failedV, fails, rHeld,
                 rEligible, rDefs, rChanges, refusedVs>>      \* nothing else

\* The replicator's own definitions change: a source gains or loses a policy
\* (eligibility), or a user activates a definition there.
RChange ==
  /\ rChanges < MaxRChanges                                                \* changes remain
  /\ rEligible' \in BOOLEAN                                                \* eligible or not
  /\ rDefs' \in RDefChoices                                                \* what it serves
  /\ rChanges' = rChanges + 1                                              \* one more change
  /\ UNCHANGED <<nextV, serv, bld, defOf, builds, marker, genNext, inflight, failedV,
                 fails, rHeld, refusedVs>>                           \* nothing else

\* Attempt a fails on the way (transport failure or backpressure). With the
\* guard the marker stays (a refresh in place changes nothing the model
\* tracks); the RED clears it as an acknowledgement would.
Fail(a) ==
  /\ a \in inflight                                                        \* it was sent
  /\ fails < MaxFails                                                      \* failures remain
  /\ inflight' = inflight \ {a}                                            \* it is gone
  /\ fails' = fails + 1                                                    \* one more failure
  /\ marker' = IF ~KeepOnTransient /\ marker = a.gen THEN 0 ELSE marker    \* kept, with the guard
  /\ failedV' = CHOOSE v \in a.vs : \A w \in a.vs : w <= v                 \* the version that failed
  /\ UNCHANGED <<nextV, serv, bld, defOf, builds, genNext, rHeld, rEligible, rDefs, rChanges,
                 refusedVs>>                                               \* nothing else

\* The replicator answers attempt a, version by version, from its state NOW,
\* each version getting the first refusal that applies, in the order
\* ViewNotSyncable, ViewMaintainedHere, ViewDefinitionNotServed,
\* ViewBlockInvalid. A refused version is final (with the NotServed guard off,
\* a ViewDefinitionNotServed answer is taken as transient, with the
\* InvalidFinal guard off a ViewBlockInvalid one is, and with the
\* MaintainedFinal guard off a ViewMaintainedHere one is). The marker is
\* compare-deleted when nothing in the answer is transient and, with the
\* AckCovers fix, the attempt carried every current head of the group: an
\* answer about one head says nothing about another head still owed.
Answer(a) ==
  /\ a \in inflight                                                        \* it was sent
  /\ LET notSyncable == IF rEligible THEN {} ELSE a.vs                     \* ViewNotSyncable
         maintained == IF rEligible /\ RMaintains THEN a.vs ELSE {}         \* ViewMaintainedHere, held or not
         notServed == IF rEligible /\ ~RMaintains                            \* ViewDefinitionNotServed
                      THEN {v \in a.vs : defOf[v] \notin rDefs} ELSE {}
         invalid == (a.vs \cap BadVs) \ (notSyncable \cup maintained \cup notServed) \* ViewBlockInvalid
         refused == notSyncable \cup maintained \cup notServed \cup invalid   \* not taken
         taken == a.vs \ refused                                           \* delivered
         transient == (IF NotServedFinal THEN {} ELSE notServed)           \* RED: retried
                      \cup (IF InvalidFinal THEN {} ELSE invalid)           \* RED: retried
                      \cup (IF MaintainedFinal THEN {} ELSE maintained)     \* RED: retried
         final == refused \ transient                                      \* final refusals
     IN /\ inflight' = inflight \ {a}                                      \* answered
        /\ rHeld' = rHeld \cup taken                                       \* the replicator holds them
        /\ refusedVs' = refusedVs \cup final                               \* counted as refused
        /\ marker' = IF /\ transient = {}                                 \* nothing transient
                        /\ marker = a.gen                                  \* the marker it ran under
                        /\ AckCovers => CurHeads \subseteq a.vs            \* every head answered (the fix)
                     THEN 0 ELSE marker                                    \* cleared on acknowledgement
        /\ failedV' = IF transient = {} THEN failedV                       \* RED bookkeeping
                      ELSE CHOOSE v \in transient : \A w \in transient : w <= v
  /\ UNCHANGED <<nextV, serv, bld, defOf, builds, genNext, fails, rEligible, rDefs,
                 rChanges>>                                                \* nothing else

\* The sweep replays the marker once nothing of the group is in flight. With
\* the guard it sends every current head; with no head it clears the marker.
Replay ==
  /\ marker # 0                                                            \* a marker stands
  /\ inflight = {}                                                         \* nothing in flight
  /\ LET hs == CASE ReplaySends = "Heads" -> CurHeads                      \* the design
                 [] ReplaySends = "Serving" -> serv.heads                  \* RED: serving only
                 [] ReplaySends = "Failed" -> {failedV} \ {0}              \* RED: the failed version
     IN IF hs = {}
          THEN /\ NoHeadClears                                             \* RED: nothing happens
               /\ marker' = 0                                              \* nothing to send: cleared
               /\ UNCHANGED inflight                                       \* nothing sent
          ELSE /\ inflight' = {[vs |-> hs, gen |-> marker]}                \* sent under the marker
               /\ UNCHANGED marker                                         \* which stays
  /\ UNCHANGED <<nextV, serv, bld, defOf, builds, genNext, failedV, fails, rHeld,
                 rEligible, rDefs, rChanges, refusedVs>>      \* nothing else

\* Every step the system can take.
Next ==
  \/ \E r \in BOOLEAN : CommitServing(r)                                   \* a serving write
  \/ CommitBuilding                                                        \* a rebuild write
  \/ \E d \in Defs : StartBuild(d)                                         \* a refresh or activation
  \/ Switch                                                                \* a build completes
  \/ RChange                                                               \* the replicator changes
  \/ \E a \in inflight : Fail(a) \/ Answer(a)                              \* an answer or failure
  \/ Replay                                                                \* the sweep

\* Eventual connectivity: attempts are eventually answered and the sweep runs.
Fairness == WF_vars(\E a \in inflight : Answer(a)) /\ WF_vars(Replay)

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* Every current head is held or finally refused by the replicator, or is on
\* its way there, or the sender still holds a marker for the group: no
\* transient failure forgotten.
INV_NothingForgotten ==
  \A v \in CurHeads :
    \/ v \in rHeld \cup refusedVs                 \* held or finally refused
    \/ \E a \in inflight : v \in a.vs              \* still on its way
    \/ marker # 0                                 \* or owed by the marker

\* The marker is eventually cleared for good: no push repeats forever.
PROP_MarkerSettles == <>[](marker = 0)

\* Eventually the replicator holds every current head it does not refuse, or
\* the sender holds a marker.
PROP_HeadsReachReceiver ==
  <>[](marker # 0 \/ \A v \in CurHeads : v \in rHeld \cup refusedVs)
====
