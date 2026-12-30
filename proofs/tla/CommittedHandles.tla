---- MODULE CommittedHandles ----
\* The story, in plain words.
\*
\* To read a collection's documents, a transaction first loads the collection's
\* definition: its fields, its indexes and whether each index is ready. Loading
\* takes several reads of the store, so the node keeps the last load and hands
\* it to later transactions. This model follows ONE collection.
\*
\* Who acts: a changer, which changes the definition and commits, several times;
\* readers, which each look at one moment of the store (their snapshot) from
\* start to end; and one writer, which stages a definition of its own that is
\* never committed.
\*
\* The store counts the committed definition changes in one number, the version.
\* A kept load is marked with the version its transaction saw.
\*
\* What can happen: a reader that began before a change is still at work after
\* it, beside readers that began after it. The writer loads the collection too,
\* and finds its own staged definition.
\*
\* What must never happen: a reader works with a definition other than the one
\* in its own snapshot.
\*
\* The guards:
\*   - MatchVersion: a kept load is used only by a reader that sees the version
\*     it is marked with;
\*   - ReadersOnly: only a transaction that cannot write keeps its load;
\*   - OneCommit: a definition and the count of it become visible together.
\*
\* crates/database/db/src/collection/loader.rs query_collection is a load, and
\* LoadedCollections::publish keeps it (a view build keeps all of its loads in
\* one publish, which is as many steps of this model as it has loads).
\* crates/database/db/src/txn/mod.rs DbTxn::committed_collections decides who
\* may use and keep one. crates/database/db/src/read/lensed/generation_cache.rs
\* GenerationCache::get and GenerationCache::publish_all hold the kept load. The
\* count is crates/engine/datastore/src/multistore.rs
\* SharedTxn::advance_schema_version.

\* Arithmetic on the counts.
EXTENDS Naturals

\* Readers: the readers. Changes: how many times the definition changes.
\* MatchVersion, ReadersOnly, OneCommit: TRUE keeps that guard, FALSE removes
\* it.
CONSTANTS Readers, Changes, MatchVersion, ReadersOnly, OneCommit

\* A definition is named by the number of changes made so far. The writer's
\* staged one has a name no committed definition has.
Staged == Changes + 1

\* def: the committed definition. version: the committed count. kept: the load
\* the node keeps, with the version it is marked with. at: where each reader is
\* in its work. snap: what each reader's snapshot holds. used: the definition
\* each reader works with. staged: whether the writer has loaded its own.
VARIABLES def, version, kept, at, snap, used, staged

\* All the variables together, for the "nothing else changes" shorthand.
vars == <<def, version, kept, at, snap, used, staged>>

\* At the start nothing has changed, nothing is kept and nobody is at work.
Init == /\ def = 0
        /\ version = 0
        /\ kept = [has |-> FALSE, version |-> 0, def |-> 0]
        /\ at = [r \in Readers |-> "idle"]
        /\ snap = [r \in Readers |-> [def |-> 0, version |-> 0]]
        /\ used = [r \in Readers |-> 0]
        /\ staged = FALSE

\* The changer commits a new definition, and with the guard its count too.
Change == /\ def < Changes
          \* The definition of before is counted already.
          /\ version = def
          /\ def' = def + 1
          /\ version' = IF OneCommit THEN version + 1 ELSE version
          \* Nothing else changes.
          /\ UNCHANGED <<kept, at, snap, used, staged>>

\* Without the guard, the count follows in a commit of its own.
CountLater == /\ version < def
              /\ version' = version + 1
              \* Nothing else changes.
              /\ UNCHANGED <<def, kept, at, snap, used, staged>>

\* A reader begins: its snapshot is the store as it is now, for good.
Begin(r) == /\ at[r] = "idle"
            /\ snap' = [snap EXCEPT ![r] = [def |-> def, version |-> version]]
            /\ at' = [at EXCEPT ![r] = "load"]
            \* Nothing else changes.
            /\ UNCHANGED <<def, version, kept, used, staged>>

\* Whether reader r may use the kept load.
Usable(r) == /\ kept.has
             /\ (MatchVersion => kept.version = snap[r].version)

\* What the node keeps once a transaction that sees version v loaded d: that
\* load, unless a load of a newer version is kept already.
Keep(v, d) == IF kept.has /\ kept.version > v
              THEN kept
              ELSE [has |-> TRUE, version |-> v, def |-> d]

\* A reader takes the kept load.
Reuse(r) == /\ at[r] = "load"
            /\ Usable(r)
            /\ used' = [used EXCEPT ![r] = kept.def]
            /\ at' = [at EXCEPT ![r] = "done"]
            \* Nothing else changes.
            /\ UNCHANGED <<def, version, kept, snap, staged>>

\* A reader loads the definition from its own snapshot, and will keep it.
Load(r) == /\ at[r] = "load"
           /\ ~Usable(r)
           /\ used' = [used EXCEPT ![r] = snap[r].def]
           /\ at' = [at EXCEPT ![r] = "keep"]
           \* Nothing else changes.
           /\ UNCHANGED <<def, version, kept, snap, staged>>

\* The reader hands its load to the node, maybe long after it made it.
Publish(r) == /\ at[r] = "keep"
              /\ kept' = Keep(snap[r].version, used[r])
              /\ at' = [at EXCEPT ![r] = "done"]
              \* Nothing else changes.
              /\ UNCHANGED <<def, version, snap, used, staged>>

\* The writer loads the collection and finds what it staged. With the guard it
\* keeps it to itself; without, the node keeps it under the committed count.
WriterLoads == /\ ~staged
               /\ staged' = TRUE
               /\ kept' = IF ReadersOnly THEN kept ELSE Keep(version, Staged)
               \* Nothing else changes.
               /\ UNCHANGED <<def, version, at, snap, used>>

\* One step of the system: one of them does one of its steps.
Next == \/ Change
        \/ CountLater
        \/ WriterLoads
        \/ \E r \in Readers : Begin(r) \/ Reuse(r) \/ Load(r) \/ Publish(r)

\* The whole behaviour: start as in Init, then take steps (or stand still).
Spec == Init /\ [][Next]_vars

\* Promise: a reader that has a definition has the one in its own snapshot.
INV_OwnSnapshot == \A r \in Readers : at[r] \in {"keep", "done"} => used[r] = snap[r].def

\* Promise: a kept load is the definition its version stands for.
INV_KeptIsItsVersion == kept.has => kept.def = kept.version

====
