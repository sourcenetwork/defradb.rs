---- MODULE SagaxCatalogPublish ----
\* The story, in plain words.
\*
\* A database has ONE sagax engine, shared by every collection. The engine can only
\* compile a query for a collection it has been told about. Telling it is called
\* "publishing the catalog".
\*
\* Who acts: registrars. A registrar is a query thread that meets a collection the
\* engine does not know yet. Several registrars can run at the same moment, each
\* for a different collection, and nothing makes one wait for another.
\*
\* What can happen: each registrar first adds its collection to a shared list
\* (one atomic swap), then copies the whole list, then hands that copy to the
\* engine. The engine keeps the list in two places, its layouts (how stored bytes
\* are read) and its catalog (which collections and fields exist), and a registrar
\* fills them one after the other, not together. Two registrars can hand over their
\* copies in either order, so an old, shorter copy can land on top of a newer,
\* longer one, in one place or in both.
\*
\* What must never happen: every registrar has finished, and one of the engine's
\* two places still lacks a collection that is on the list. That collection would
\* never be compiled again, and nobody would notice.
\*
\* The guard: after handing over its copy, a registrar looks at the list again.
\* If the list is not what it copied, it copies and hands over once more.
\*
\* crates/engine/query/src/sagax_bridge/mod.rs SagaxRuntime::binding registers a
\* collection, and SagaxRuntime::publish hands the list to the engine and looks again.

\* Finite sets give us Cardinality; we only use plain set operations besides.
EXTENDS FiniteSets

\* Registrars: the threads that register. Recheck: TRUE keeps the guard, FALSE removes it.
CONSTANTS Registrars, Recheck

\* listed: the shared list of registered collections (one per registrar, named after it).
\* layouts: the collections the engine's layouts were last told about.
\* catalog: the collections the engine's catalog was last told about.
\* copy: what each registrar copied from the list before handing it over.
\* pc: where each registrar is in its steps.
VARIABLES listed, layouts, catalog, copy, pc

\* All variables together, for "nothing else changes".
vars == <<listed, layouts, catalog, copy, pc>>

\* At the start nothing is listed, the engine knows nothing, and nobody has begun.
Init == /\ listed = {}
        /\ layouts = {}
        /\ catalog = {}
        /\ copy = [r \in Registrars |-> {}]
        /\ pc = [r \in Registrars |-> "add"]

\* Step 1: a registrar adds its own collection to the shared list, in one atomic swap.
Add(r) == /\ pc[r] = "add"
          /\ listed' = listed \cup {r}
          /\ pc' = [pc EXCEPT ![r] = "copy"]
          /\ UNCHANGED <<layouts, catalog, copy>>

\* Step 2: it copies the whole list as it is right now.
Copy(r) == /\ pc[r] = "copy"
           /\ copy' = [copy EXCEPT ![r] = listed]
           /\ pc' = [pc EXCEPT ![r] = "layouts"]
           /\ UNCHANGED <<listed, layouts, catalog>>

\* Step 3: it hands its copy to the engine's layouts, replacing whatever they held.
StoreLayouts(r) == /\ pc[r] = "layouts"
                   /\ layouts' = copy[r]
                   /\ pc' = [pc EXCEPT ![r] = "catalog"]
                   /\ UNCHANGED <<listed, catalog, copy>>

\* Step 4: it hands the same copy to the engine's catalog, replacing whatever it held.
StoreCatalog(r) == /\ pc[r] = "catalog"
                   /\ catalog' = copy[r]
                   /\ pc' = [pc EXCEPT ![r] = "look"]
                   /\ UNCHANGED <<listed, layouts, copy>>

\* Step 5: it looks at the list again. With the guard, a changed list sends it back
\* to step 2. Without the guard, it stops whatever the list says.
Look(r) == /\ pc[r] = "look"
           /\ pc' = [pc EXCEPT ![r] = IF Recheck /\ listed # copy[r] THEN "copy" ELSE "done"]
           /\ UNCHANGED <<listed, layouts, catalog, copy>>

\* Any registrar may take its next step at any time.
Next == \E r \in Registrars :
            Add(r) \/ Copy(r) \/ StoreLayouts(r) \/ StoreCatalog(r) \/ Look(r)

\* The whole behaviour: start, then steps in any order.
Spec == Init /\ [][Next]_vars

\* Promise: once every registrar has finished, both of the engine's places hold exactly
\* the listed collections.
INV_Converged == (\A r \in Registrars : pc[r] = "done")
                    => (layouts = listed /\ catalog = listed)

\* Promise: neither place is ever told about a collection that is not on the list.
INV_EngineNeverAhead == layouts \subseteq listed /\ catalog \subseteq listed

====
