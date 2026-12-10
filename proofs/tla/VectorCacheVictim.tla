---- MODULE VectorCacheVictim ----
\* The story, in plain words.
\*
\* A node keeps the codes of its DiskANN indexes in memory under one budget.
\* When the budget is full, an index whose searches keep being refused room
\* (the requester) may take the codes of another index (the victim). This
\* model is about who may be picked. How the victim's table is then taken
\* away safely is VectorCacheReclamation.tla's subject.
\*
\* The rule: a victim must be idle to the requester, which means the
\* requester has been searched K times since the victim's last search. The
\* node counts every search with one clock. Each index remembers the tick of
\* its latest search, and the ticks of its own last K searches. A victim is
\* idle to a requester when the victim's latest tick is older than the oldest
\* of the requester's last K ticks.
\*
\* Idle is measured against the requester on purpose. Measuring it against
\* the node ("not among the node's last K searches") depends on how many
\* indexes share the node: with more than K indexes searched in rotation,
\* each one is outside the node's last K searches whenever another one
\* looks, and they take each other's codes for ever. The RED configuration
\* NodeClock plants exactly that rule.
\*
\* A search counts in two steps, as the code does: it first writes its tick
\* into its index's last-K list (Begin), then publishes it as the index's
\* latest tick (Publish). Other searches of the same index can run between
\* the two, which is why "never pick yourself" is a rule of its own: after K
\* newer searches of the requester have begun and none has published, the
\* requester looks idle to itself.
\*
\* What must never happen:
\*   * an index is picked that was searched within the requester's last K
\*     searches (INV_IdleVictim);
\*   * the requester picks itself (INV_NotSelf);
\*   * an idle index is picked while one searched longer ago is passed over
\*     (INV_OldestFirst);
\*   * codes are taken for an index that was not refused room
\*     (INV_Pressure);
\*   * codes are taken for an index that was dropped (INV_LiveRequester).
\*
\* Each action and the Rust code it models
\* (crates/database/db/src/index/vector/engine/diskann/reclamation.rs):
\*   Begin, Publish  Search::begin, Activity::enter, Activity::publish
\*   Refuse          Search::finish counting the codes refused room
\*   Drop            CodeCaches::evict
\*   Take            Search::finish, Registry::reclaim, Activity::idle_through
\*
\* Guard by guard, the RED configuration that removes it:
\*   IdleOnly         MC_VectorCacheVictim_Red_ColdOnly.cfg
\*   RequesterWindow  MC_VectorCacheVictim_Red_NodeClock.cfg
\*   NotSelf          MC_VectorCacheVictim_Red_Self.cfg
\*   OldestFirst      MC_VectorCacheVictim_Red_OldestFirst.cfg
\*   NeedPressure     MC_VectorCacheVictim_Red_NoPressure.cfg
\*   LiveRequester    MC_VectorCacheVictim_Red_DroppedRequester.cfg

\* Numbers count ticks; finite sets bound how many searches run at once.
EXTENDS Naturals, FiniteSets

\* Each switch is one guard of the code; a RED run turns one off.
CONSTANTS
    \* Only an idle index is picked.
    IdleOnly,
    \* Idle is measured in the requester's searches, not the node's.
    RequesterWindow,
    \* The requester never picks itself.
    NotSelf,
    \* Of the idle indexes, the one searched longest ago is picked.
    OldestFirst,
    \* Only a requester that was refused room looks for a victim.
    NeedPressure,
    \* Only a live index looks for a victim.
    LiveRequester

\* The node's clock and each index's record of its searches.
VARIABLES
    \* How many searches have begun on the node.
    tick,
    \* For each index, the ticks of its last two searches, older one first.
    ring,
    \* For each index, the tick of its latest published search; zero if none.
    last,
    \* For each index, the ticks begun and not yet published.
    begun

\* What each index holds and whether it wants room.
VARIABLES
    \* Whether a search of the index was refused room since its last look.
    refused,
    \* Whether the index still exists.
    live,
    \* Whether the index holds codes that can be taken.
    holds

\* What went wrong so far; the invariants read these.
VARIABLES
    \* A victim was picked that was not idle to its requester.
    tookBusy,
    \* A requester picked itself.
    tookSelf,
    \* A victim was picked while an idle index searched longer ago was not.
    skippedOlder,
    \* A requester that was not refused room took codes.
    tookUnpressed,
    \* A dropped requester took codes.
    tookForDropped

\* Every variable, for the steps that leave most of them alone.
vars == <<tick, ring, last, begun, refused, live, holds,
          tookBusy, tookSelf, skippedOlder, tookUnpressed, tookForDropped>>

\* Three indexes: a requester and two it might pick from.
Indexes == 1..3
\* The searches of the requester an index sits out before it is idle to it.
\* The code's IDLE_SEARCHES is eight; two is enough to tell the rules apart.
K == 2
\* The most searches in one run, to keep the run finite.
MaxTick == 5

\* The larger of two ticks.
Max(a, b) == IF a >= b THEN a ELSE b

\* The index has been searched K times, so its last-K list is full.
RingFull(r) == ring[r][1] > 0

\* The victim's latest search is older than the requester's last K searches.
IdleToRequester(v, r) == RingFull(r) /\ last[v] < ring[r][1]

\* The rule the RED run NodeClock plants: the victim is not among the last K
\* searches on the whole node.
IdleToNode(v) == tick >= last[v] + K

\* The idleness rule in force.
Idle(v, r) == IF RequesterWindow THEN IdleToRequester(v, r) ELSE IdleToNode(v)

\* The indexes the requester may pick from under the guards in force.
Candidates(r) ==
    \* Any index that holds codes,
    {v \in Indexes : /\ holds[v]
                     \* other than the requester,
                     /\ (NotSelf => v # r)
                     \* that is idle to it.
                     /\ (IdleOnly => Idle(v, r))}

\* At first nothing has been searched, every index is live and holds codes.
Init ==
    \* The clock is at zero and no index has a search on record.
    /\ tick = 0 /\ ring = [i \in Indexes |-> <<0, 0>>]
    \* No latest tick, nothing begun.
    /\ last = [i \in Indexes |-> 0] /\ begun = [i \in Indexes |-> {}]
    \* Nobody was refused room; all are live and hold codes.
    /\ refused = [i \in Indexes |-> FALSE]
    \* Every index exists.
    /\ live = [i \in Indexes |-> TRUE]
    \* Every index holds codes.
    /\ holds = [i \in Indexes |-> TRUE]
    \* Nothing has gone wrong.
    /\ tookBusy = FALSE /\ tookSelf = FALSE /\ skippedOlder = FALSE
    \* No requester has taken anything.
    /\ tookUnpressed = FALSE /\ tookForDropped = FALSE

\* A search of index i begins: it takes a tick and writes it into the list.
Begin(i) ==
    \* The index exists, ticks remain, and at most two of its searches run.
    /\ live[i] /\ tick < MaxTick /\ Cardinality(begun[i]) < 2
    \* The node's clock moves on.
    /\ tick' = tick + 1
    \* The new tick pushes the older of the two remembered ticks out.
    /\ ring' = [ring EXCEPT ![i] = <<ring[i][2], tick + 1>>]
    \* The search has begun and not yet published its tick.
    /\ begun' = [begun EXCEPT ![i] = @ \cup {tick + 1}]
    \* Nothing else changes.
    /\ UNCHANGED <<last, refused, live, holds,
                   tookBusy, tookSelf, skippedOlder, tookUnpressed,
                   tookForDropped>>

\* A search of index i publishes its tick as the index's latest.
Publish(i) ==
    \* One of its begun searches gets there.
    \E t \in begun[i] :
        \* The latest tick only ever moves forward.
        /\ last' = [last EXCEPT ![i] = Max(@, t)]
        \* That search is no longer waiting to publish.
        /\ begun' = [begun EXCEPT ![i] = @ \ {t}]
        \* Nothing else changes.
        /\ UNCHANGED <<tick, ring, refused, live, holds,
                       tookBusy, tookSelf, skippedOlder, tookUnpressed,
                       tookForDropped>>

\* A search of index i is refused room for the codes it read.
Refuse(i) ==
    \* The index exists and has a published search.
    /\ live[i] /\ last[i] > 0
    \* It now wants room.
    /\ refused' = [refused EXCEPT ![i] = TRUE]
    \* Nothing else changes.
    /\ UNCHANGED <<tick, ring, last, begun, live, holds,
                   tookBusy, tookSelf, skippedOlder, tookUnpressed,
                   tookForDropped>>

\* Index i is dropped: it is gone and holds nothing.
Drop(i) ==
    \* It existed.
    /\ live[i]
    \* It no longer does, and its codes are gone with it.
    /\ live' = [live EXCEPT ![i] = FALSE]
    \* A dropped index holds nothing to take.
    /\ holds' = [holds EXCEPT ![i] = FALSE]
    \* Nothing else changes.
    /\ UNCHANGED <<tick, ring, last, begun, refused,
                   tookBusy, tookSelf, skippedOlder, tookUnpressed,
                   tookForDropped>>

\* A finishing search of requester r takes victim v's codes.
Take(r, v) ==
    \* A search of r has published, so one can be finishing.
    /\ last[r] > 0
    \* The requester exists and was refused room.
    /\ (LiveRequester => live[r]) /\ (NeedPressure => refused[r])
    \* The victim is one the guards in force allow.
    /\ v \in Candidates(r)
    \* No other allowed index was searched longer ago.
    /\ (OldestFirst => \A w \in Candidates(r) : last[v] <= last[w])
    \* The victim's codes are gone, and the requester starts counting anew.
    /\ holds' = [holds EXCEPT ![v] = FALSE]
    \* Its pressure is spent on this look.
    /\ refused' = [refused EXCEPT ![r] = FALSE]
    \* Remember a victim that was searched within r's last K searches.
    /\ tookBusy' = (tookBusy \/ ~IdleToRequester(v, r))
    \* Remember a requester that picked itself.
    /\ tookSelf' = (tookSelf \/ v = r)
    \* Remember an allowed index that was searched longer ago than v.
    /\ skippedOlder' = (skippedOlder \/ \E w \in Candidates(r) : last[w] < last[v])
    \* Remember a requester that was not refused room.
    /\ tookUnpressed' = (tookUnpressed \/ ~refused[r])
    \* Remember a requester that no longer exists.
    /\ tookForDropped' = (tookForDropped \/ ~live[r])
    \* Nothing else changes.
    /\ UNCHANGED <<tick, ring, last, begun, live>>

\* Everything that can happen next, for any index or pair of indexes.
Next ==
    \* One index searches, is refused room or is dropped,
    \/ \E i \in Indexes : Begin(i) \/ Publish(i) \/ Refuse(i) \/ Drop(i)
    \* or one index takes another's codes.
    \/ \E r \in Indexes, v \in Indexes : Take(r, v)

\* A run starts at Init and takes Next steps, or stands still.
Spec == Init /\ [][Next]_vars

\* Every victim had sat out its requester's last K searches.
INV_IdleVictim == ~tookBusy

\* No requester ever takes its own codes.
INV_NotSelf == ~tookSelf

\* The idle index searched longest ago is always the one picked.
INV_OldestFirst == ~skippedOlder

\* Codes are only taken for an index that was refused room.
INV_Pressure == ~tookUnpressed

\* Codes are never taken for a dropped index.
INV_LiveRequester == ~tookForDropped
====
