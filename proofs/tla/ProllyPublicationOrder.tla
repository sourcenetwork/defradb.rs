------------------------- MODULE ProllyPublicationOrder -------------------------
\* The story, in plain words.
\*
\* Who acts: the one owner of a store's prolly trees (`ProllyNodes` in
\* crates/engine/storage/src/stores/prolly_nodes.rs). It takes publications of
\* its complete live root set (`ProllyNodes::publication`), each numbered by
\* the put generation it was taken at, and a caller's regolith transaction
\* stages each one (`Publication::stage`). Several can be out at once, and
\* each one's transaction commits, fails or is dropped on its own, in any order.
\*
\* What can happen: a transaction that commits replaces the stored root list
\* with its publication's roots, and stores that publication's number beside
\* them, in the same commit. A stage reads the stored number and the list,
\* both validated in the same transaction, so a commit that raced it makes the
\* transaction stage again against the new list. With StaleCheck on, a stage
\* that finds a number above its own fails and the caller never calls
\* `published`.
\*
\* What must never happen: the stored root list belongs to a publication taken
\* before one that already committed (ListIsNewest). Then the newer roots would
\* leave the list, and a reclaim would delete the nodes only they name
\* (NewestRootsListed).
\*
\* What this model trusts. It is one tree: each tree's roots carry an order
\* key of their own, so publications of different trees never compare. One
\* handle numbers the publications, so a number orders them. A publication from another handle, or from a restarted owner,
\* is a new owner of the list: it replaces the list as it commits, which
\* `ProllyNodes::publish` documents, and is not modeled. Which nodes a
\* publication writes is the business of ProllyNodeCache.tla and
\* ProllyNodeReclaim.tla; here a root is a name.
EXTENDS Naturals, FiniteSets

\* The guard. The RED configuration turns it off.
CONSTANTS
  StaleCheck  \* a stage that finds a later publication's number fails

\* The roots a publication can name, and how many publications are taken.
CONSTANTS Roots, MaxPubs

Pubs == 1..MaxPubs

VARIABLES
  taken,   \* how many publications have been taken; the next number is taken + 1
  out,     \* the numbers of the publications whose transaction is not done
  plan,    \* the roots each publication names, by number
  list,    \* the stored root list
  stamp,   \* the number stored with it (0 before any commit)
  newest   \* the highest number that has committed (0 before any)

vars == <<taken, out, plan, list, stamp, newest>>

\* Every variable holds what its comment says.
TypeOK ==
  /\ taken \in 0..MaxPubs /\ out \subseteq Pubs
  /\ plan \in [Pubs -> SUBSET Roots]
  /\ list \subseteq Roots /\ stamp \in 0..MaxPubs /\ newest \in 0..MaxPubs

\* Nothing taken, nothing stored.
Init ==
  /\ taken = 0 /\ out = {}
  /\ plan = [p \in Pubs |-> {}]
  /\ list = {} /\ stamp = 0 /\ newest = 0

\* The owner takes a publication of the roots r, numbered after the last
\* (`ProllyNodes::publication`).
Take(r) ==
  /\ taken < MaxPubs
  /\ taken' = taken + 1
  /\ out' = out \cup {taken + 1}
  /\ plan' = [plan EXCEPT ![taken + 1] = r]
  /\ UNCHANGED <<list, stamp, newest>>

\* A stage whose number is below the stored one is stale, and with
\* StaleCheck it fails (`Publication::stage`).
Stale(p) == StaleCheck /\ p < stamp

\* The transaction of publication p stages and commits: the list and its
\* number are replaced together.
Commit(p) ==
  /\ p \in out
  /\ ~Stale(p)
  /\ list' = plan[p] /\ stamp' = p
  /\ newest' = IF p > newest THEN p ELSE newest
  /\ out' = out \ {p}
  /\ UNCHANGED <<taken, plan>>

\* The stage of publication p finds a later number and fails: the
\* transaction stores nothing, and the caller drops the publication.
Refuse(p) ==
  /\ p \in out
  /\ Stale(p)
  /\ out' = out \ {p}
  /\ UNCHANGED <<taken, plan, list, stamp, newest>>

\* The transaction of publication p fails or is dropped before its commit.
Fail(p) ==
  /\ p \in out
  /\ out' = out \ {p}
  /\ UNCHANGED <<taken, plan, list, stamp, newest>>

Next ==
  \/ \E r \in SUBSET Roots : Take(r)
  \/ \E p \in Pubs : Commit(p) \/ Refuse(p) \/ Fail(p)

Spec == Init /\ [][Next]_vars

\* The stored list is the newest committed publication's.
ListIsNewest == stamp = newest

\* Every root the newest committed publication names is in the list.
NewestRootsListed == newest > 0 => plan[newest] \subseteq list
================================================================================
