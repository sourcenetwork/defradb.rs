---- MODULE DiskAnnClusterKeys ----
\* The story, in plain words.
\*
\* A DiskANN index with resident codes keeps one graph record per node: the
\* ids of its neighbours. To put neighbours next to each other on disk, a
\* record's key starts with a cluster tag, so the records of one cluster sort
\* together and one page read serves several hops of a walk. A walk only
\* knows a neighbour's id, so it needs the cluster to build the key. The
\* cluster sits beside the node's code (the CODE key), and every search finds
\* it in the shared in-memory copy of the codes: the code cache.
\*
\* Who acts:
\*   * merges, one transaction each, which link nodes into the graph and
\*     consolidate deleted ones out of it, each bumping the generation;
\*   * a rebuild (a reindex, a truncate and retrain), which replaces the
\*     whole graph and its codes under a new training, whose generations
\*     start over at zero. A truncate also moves the index to a new epoch,
\*     which is part of the version Rust compares; the new training already
\*     tells the two builds apart, so the model keeps no epoch;
\*   * searches, each reading one snapshot, that is one version: a training
\*     and a generation of it;
\*   * the code cache, shared by every search and merge, loaded by one of
\*     them from its own snapshot: possibly older or newer than another's,
\*     and marked with the version it holds.
\*
\* What can happen: a node is linked (first time, or again after an update),
\* a node is consolidated away, and later linked again into another cluster,
\* or the index is rebuilt with every node placed anew. The cache can be
\* loaded from any version at any time, and a search or a merge can keep in
\* it a code it read on a miss. An index written
\* before clusters existed starts with some nodes in the old layout: a code
\* with no cluster and a record keyed by the id alone. Such a node keeps that
\* key when linked again, and takes a cluster only once it is consolidated
\* away and linked fresh.
\*
\* Merges find a node's record the way searches do: through the cache first
\* (record.rs `DiskAnn::locate`, which `link` and `consolidate` call). So a
\* stale cache can mislead a merge too, not just a search. The Rust merge
\* reads the cache only when it holds the version the merge reads, and
\* never for a node it wrote itself (record.rs `DiskAnn::cache_for`); this
\* model lets a merge read a cache of any version, which includes that.
\* The codes themselves are ranked by, and a code of another training means
\* nothing under this one's codebooks, so what the cache serves a snapshot
\* must be that snapshot's own (INV_CacheCommitted).
\*
\* A merge's writes are staged in its transaction before they commit, and the
\* merge may fill a cache miss from the transaction. It may only fill what
\* the committed state holds: a code of its own uncommitted writes would be
\* seen by every search before the merge commits (or after it fails).
\*
\* Generations start over after a rebuild: the second merge of the new
\* training makes generation 2 again. A cache known by its generation alone
\* would then serve the old training's codes as the new one's.
\*
\* Left out: a search inside an explicit transaction that itself trained the
\* index can load that transaction's uncommitted codes. They are cached under
\* the random ID of its training, which no other reader has, and the next load
\* of a committed version replaces them.
\*
\* What must never happen:
\*   * a node has two records, or a record at a key its code does not name
\*     (INV_OneRecord): a walk would read a stale copy of its edges;
\*   * a search misses a record its snapshot holds (INV_FindsRecord): the
\*     walk would skip that node and lose recall;
\*   * the cache serves a snapshot a place that snapshot does not hold
\*     (INV_CacheCommitted): a merge's uncommitted code, or a code of another
\*     training, reached a search.
\*
\* The guards the Rust code keeps:
\*   * KeepCluster: a node linked again keeps the place its record already
\*     has, so its record is rewritten at the same key
\*     (graph.rs `DiskAnn::link`, which locates the node's record first);
\*   * Fallback: a lookup that does not find a record at the key the cache
\*     names reads the cluster from its own snapshot and tries that key
\*     (record.rs `DiskAnn::locate`). Without it a search skips a node, and a
\*     merge takes a linked node for a new one and gives it a second record;
\*   * KeepOut: a merge never puts a code it read from its own uncommitted
\*     transaction into the cache (record.rs `DiskAnn::cache_for` skips
\*     every node in the merge's written set, merge.rs `DiskAnn::merge`);
\*   * ByTraining: the cache serves a snapshot only of its own training and
\*     generation (cache.rs `CodeCache::get_at`, codec.rs `Version`, which
\*     holds the epoch too).
\*
\* Rust anchors: `crates/database/db/src/index/vector/engine/diskann/graph.rs`
\* `link`; `record.rs` `locate`, `record`, `choose_cluster`, `cache_for`;
\* `merge.rs` `consolidate`; `codec.rs` `graph_key`, `encode_code`,
\* `decode_code`, `Version`; `cache.rs` `get_at`, `insert_at`, `replace`;
\* `build.rs` (the rebuild's new training).

EXTENDS Naturals, Sequences, FiniteSets

\* Ids: the nodes. Clusters: the cluster tags a node can be given.
\* MaxGen: how many states past the first the model commits. MaxTraining:
\* how many trainings the index goes through. The four guards are switches
\* so a RED configuration can turn one off.
CONSTANTS Ids, Clusters, MaxGen, MaxTraining,
          KeepCluster, Fallback, KeepOut, ByTraining

\* None: a node with no code and no record (or, in the cache, a node the
\* cache does not hold).
None == "none"

\* Unclustered: the old layout. The node's code carries no cluster and its
\* record is keyed by the id alone (Rust: `graph_key(id, None)`, 8 bytes).
Unclustered == "unclustered"

\* Every place a record can sit: under a cluster, or at the bare id key.
Places == Clusters \cup {Unclustered}

\* The cache before anything was loaded into it: it serves no snapshot.
NoVersion == <<0, 0>>

\* snaps: every committed state, oldest first. Each holds
\*   recs, the set of <<id, place>> keys that have a record,
\*   code, the place each node's stored code names (None without a code),
\*   training, which training its codes belong to, and
\*   gen, the generation of that training's graph.
\* cache: the place the shared code cache holds for each node (None for a
\*   node it does not hold: a lookup then reads its own snapshot).
\* cacheAt: the version, <<training, gen>>, the cache holds.
\* staged: a sequence of the state a merge has written in its transaction
\*   and not yet committed, empty between merges.
VARIABLES snaps, cache, cacheAt, staged

\* Every variable, for stuttering steps.
vars == <<snaps, cache, cacheAt, staged>>

\* The newest committed state: what the next merge starts from.
Now == snaps[Len(snaps)]

\* The version of state s's codes.
Ver(s) == <<s.training, s.gen>>

\* Whether the cache serves a reader of state s: it holds s's version. Without
\* ByTraining, its generation alone is compared.
Serves(s) == /\ cacheAt # NoVersion
             /\ IF ByTraining THEN cacheAt = Ver(s) ELSE cacheAt[2] = s.gen

\* A starting state: the nodes in old hold the old layout, a code with no
\* cluster and a record at their bare id key; every other node is absent.
Start(old) ==
    \* old nodes have a record at the id key, no one else has a record
    [recs |-> {<<i, Unclustered>> : i \in old},
     \* old nodes' codes name no cluster, the rest have no code
     code |-> [i \in Ids |-> IF i \in old THEN Unclustered ELSE None],
     \* all of them of the first training, at its first generation
     training |-> 1,
     gen |-> 0]

\* At the start one state is committed: any mix of old-layout nodes (none of
\* them is an empty graph), and the cache holds nothing.
Init ==
    \* some set of nodes was written before clusters existed
    /\ \E old \in SUBSET Ids : snaps = <<Start(old)>>
    \* the cache knows no node yet
    /\ cache = [i \in Ids |-> None]
    /\ cacheAt = NoVersion
    \* no merge is running
    /\ staged = <<>>

\* Where a lookup in state s finds node i's record, or None: the place the
\* cache names (or, on a cache miss, the place s's code names); then, with
\* Fallback, the place s's own code names. A node with no code anywhere the
\* lookup reads has no record. (Rust: `DiskAnn::locate`.)
Locate(s, i) ==
    \* the first place tried: the cache's, else the snapshot's own
    LET first == IF cache[i] # None THEN cache[i] ELSE s.code[i]
    \* nothing to try when neither names a place
    IN IF first = None THEN None
       \* the first place holds the record
       ELSE IF <<i, first>> \in s.recs THEN first
       \* the fallback: the snapshot's own code names a place that holds it
       ELSE IF Fallback /\ s.code[i] # None /\ <<i, s.code[i]>> \in s.recs
            THEN s.code[i]
       \* not found
       ELSE None

\* A merge writes a new state on top of the newest one into its transaction.
\* One merge runs at a time here: a second one would conflict at commit.
Commit(state) ==
    \* no other merge holds a transaction
    /\ staged = <<>>
    \* the merge's transaction holds the new state
    /\ staged' = <<state>>
    \* nothing is committed yet and the cache is untouched
    /\ UNCHANGED <<snaps, cache, cacheAt>>

\* The merge's transaction commits: its state becomes the next generation of
\* the same training.
Land ==
    /\ staged # <<>>
    /\ snaps' = Append(snaps, [Head(staged) EXCEPT !.training = Now.training,
                                                  !.gen = Now.gen + 1])
    /\ staged' = <<>>
    \* a merge does not touch the cache; a search reloads it later
    /\ UNCHANGED <<cache, cacheAt>>

\* A rebuild commits: every node placed anew, or not at all, under a new
\* training at generation zero. A merge under way would conflict with it
\* (DiskAnnMergeClear.tla), so none is here.
Retrain ==
    /\ Len(snaps) <= MaxGen
    /\ staged = <<>>
    /\ Now.training < MaxTraining
    \* any new placement of the nodes, in the current layout
    /\ \E code \in [Ids -> Clusters \cup {None}] :
          snaps' = Append(snaps,
              [recs |-> {<<i, code[i]>> : i \in {j \in Ids : code[j] # None}},
               code |-> code,
               training |-> Now.training + 1,
               gen |-> 0])
    \* the cache still holds what it held
    /\ UNCHANGED <<cache, cacheAt, staged>>

\* The merge's transaction fails (a conflict) and nothing it wrote is kept.
Abandon ==
    /\ staged # <<>>
    /\ staged' = <<>>
    /\ UNCHANGED <<snaps, cache, cacheAt>>

\* A merge keeps in the cache the code a node has in its transaction, read on
\* a miss. With KeepOut it keeps only the codes it has not written: for those
\* its transaction holds what the committed state it reads holds.
MergeFill(i) ==
    /\ staged # <<>>
    \* the cache holds the version the merge reads, without this node
    /\ Serves(Now)
    /\ cache[i] = None
    /\ KeepOut => Head(staged).code[i] = Now.code[i]
    /\ cache' = [cache EXCEPT ![i] = Head(staged).code[i]]
    /\ UNCHANGED <<snaps, cacheAt, staged>>

\* A search keeps in the cache the code a node has in its snapshot, read on
\* a miss, while the cache holds that snapshot's version.
SearchFill(i) ==
    \E g \in 1..Len(snaps) :
        /\ Serves(snaps[g])
        /\ cache[i] = None
        /\ cache' = [cache EXCEPT ![i] = snaps[g].code[i]]
        /\ UNCHANGED <<snaps, cacheAt, staged>>

\* Link node i. The merge first looks the node up. A node it finds is linked
\* again: with KeepCluster its record is rewritten where it was found (an
\* old-layout node stays at its id key); without it the merge picks any
\* cluster, as a merge that ignored the stored place would. A node it does
\* not find is linked fresh into any cluster.
Link(i) ==
    \* the model stops after MaxGen merges
    /\ Len(snaps) <= MaxGen
    \* where the merge finds i's record, if anywhere
    /\ LET found == Locate(Now, i)
       \* the cluster a fresh link (or a link that ignores the guard) picks
       IN \E c \in Clusters :
            \* a found node keeps its place when the guard is on
            LET p == IF KeepCluster /\ found # None THEN found ELSE c
            \* the record goes at <<i, p>> and the code names p
            IN Commit([Now EXCEPT !.recs = @ \cup {<<i, p>>},
                                  !.code[i] = p])

\* Consolidate node i away: the merge looks its record up, and deletes the
\* record it finds together with the code. A record it cannot find stays,
\* and so does the code (Rust: `consolidate` deletes only what `locate`
\* returns).
Consolidate(i) ==
    \* the model stops after MaxGen merges
    /\ Len(snaps) <= MaxGen
    \* only a node in the graph can be consolidated
    /\ Now.code[i] # None
    \* where the merge finds i's record, if anywhere
    /\ LET found == Locate(Now, i)
       \* found: drop that record and the code
       IN IF found # None
          THEN Commit([Now EXCEPT !.recs = @ \ {<<i, found>>},
                                  !.code[i] = None])
          \* not found: the merge commits without touching i
          ELSE Commit(Now)

\* A search, or a sweep's plan whose merge reads enough codes to pay for it
\* (merge.rs `DiskAnn::load_codes`), loads the shared cache from its own
\* snapshot, state g: any committed state, newer or older than other loads.
\* The memory budget may leave any of the codes out.
LoadCache ==
    \* the state the loading search reads, and the codes that fit
    \E g \in 1..Len(snaps), fit \in SUBSET Ids :
        \* the cache now holds that snapshot's places, for its version
        /\ cache' = [i \in Ids |-> IF i \in fit THEN snaps[g].code[i] ELSE None]
        /\ cacheAt' = Ver(snaps[g])
        \* loading changes nothing in the store or in a merge's transaction
        /\ UNCHANGED <<snaps, staged>>

\* What a step can be: a link, a consolidation, the merge ending, a rebuild,
\* a cache load, or a fill by a merge or a search.
Next ==
    \/ \E i \in Ids : Link(i)
    \/ \E i \in Ids : Consolidate(i)
    \/ Land
    \/ Abandon
    \/ Retrain
    \/ LoadCache
    \/ \E i \in Ids : MergeFill(i) \/ SearchFill(i)

\* The whole behaviour: start with any old-layout nodes, then take any steps.
Spec == Init /\ [][Next]_vars

\* Promise: in every committed state a node has at most one record, and that
\* record sits at the key its code names, in either layout.
INV_OneRecord ==
    \A g \in 1..Len(snaps), i \in Ids :
        \A p \in Places :
            <<i, p>> \in snaps[g].recs => p = snaps[g].code[i]

\* Promise: a search at any generation finds every record its snapshot holds,
\* in either layout, whatever generation the shared cache was loaded from.
INV_FindsRecord ==
    \A g \in 1..Len(snaps), i \in Ids :
        (\E p \in Places : <<i, p>> \in snaps[g].recs) => Locate(snaps[g], i) # None

\* Promise: what the cache serves a snapshot is what that snapshot holds, so
\* no search sees a merge's code before it commits, or ranks by a code of
\* another training.
INV_CacheCommitted ==
    \A g \in 1..Len(snaps) :
        Serves(snaps[g]) =>
            \A i \in Ids : cache[i] = None \/ cache[i] = snaps[g].code[i]
====
