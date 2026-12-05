---- MODULE TxnViewStamp ----
\* The story, in plain words.
\*
\* A transaction runs statements one after another. Before a statement with
\* variables runs, its variable types are checked against a GraphQL schema
\* built from the collections the transaction sees: its view. Building that
\* schema, and even listing and loading the view to see whether it changed,
\* costs a lot, so the query runner keeps the last schema it built under a
\* stamp it read before listing the view, and serves it again, loading
\* nothing, while the stamp it reads is the same.
\*
\* The view changes four ways: the transaction's catalog changes (a schema
\* change, a pin, a savepoint restore), the transaction writes a key a view
\* is read from (a definition, a short ID, an index action, an owed reindex),
\* a statement rolls back to its savepoint, taking writes back, and another
\* transaction commits a schema change the transaction can fall back to. Each
\* of them moves the stamp: the catalog's change count, the transaction's
\* count of such writes (rollbacks included) and the committed epoch.
\*
\* Who acts: the transaction's statements, and the four kinds of change, at
\* any moment, also between a statement's steps (another transaction's
\* commit does not wait for this one's statement).
\*
\* What must never happen: a statement is checked against a schema built from
\* a view other than the one the transaction sees at that moment -
\* INV_ServedCurrent.
\*
\* Each guard has a RED configuration that removes it:
\*   * every kind of change moves the stamp: Red_UncountedWrite plants a write
\*     the count misses, Red_UncountedRollback a rollback it misses;
\*   * a build is kept under the stamp read before the view was listed:
\*     Red_StampAfterListing keeps it under the stamp read after, so a change
\*     between the two is kept under the new stamp.
\*
\* Rust: crates/engine/query/src/runner/mod.rs QueryRunner::request_schema and
\* keep_view; crates/engine/query/src/runner/introspection/cache.rs
\* IntrospectionSchemaCache::view_stamped and view_put;
\* crates/database/db/src/collection/provider.rs TxnCollectionProvider::view_stamp;
\* crates/database/db/src/txn/mod.rs DbTxn::view_stamp;
\* crates/database/db/src/txn/catalog.rs Catalog::stamp;
\* crates/engine/datastore/src/multistore.rs SharedTxn::catalog_writes and note_write.
EXTENDS Naturals

CONSTANTS
  MaxChanges,        \* how many changes a run makes (bounds TLC)
  Uncounted,         \* the change kind that does not move the stamp, or "none"
  StampFirst         \* TRUE: a build is kept under the stamp read before listing

\* The four kinds of change to the view.
Kinds == {"catalog", "write", "rollback", "commit"}

VARIABLES
  view,              \* which view the transaction sees now, a number
  saved,             \* the view the statement's savepoint would put back
  stamp,             \* the stamp the transaction reads now, a number
  changes,           \* how many changes have happened so far
  pc,                \* where the running statement is: "idle" or "listed"
  read,              \* the stamp the running statement read
  listed,            \* the view the running statement listed
  cache,             \* the kept build: the stamp it is kept under and its view
  ok                 \* FALSE once a statement was checked against a stale view

vars == <<view, saved, stamp, changes, pc, read, listed, cache, ok>>

\* No stamp: a build kept under no stamp is never served by one.
NoStamp == 0

\* At the start the view is the first one, nothing is kept, all is well.
Init ==
  /\ view = 1                              \* the first view
  /\ saved = 1                             \* the savepoint holds it too
  /\ stamp = 1                             \* stamps start at one
  /\ changes = 0                           \* nothing changed yet
  /\ pc = "idle"                           \* no statement is running
  /\ read = NoStamp                        \* no stamp read yet
  /\ listed = 0                            \* no view listed yet
  /\ cache = [stamp |-> NoStamp, view |-> 0] \* nothing kept
  /\ ok = TRUE                             \* nothing checked yet

\* A change of kind k: a rollback puts the saved view back, every other kind
\* makes a new view. The stamp moves unless k is the uncounted kind.
Change(k) ==
  /\ changes < MaxChanges                  \* bound the run
  /\ k = "commit" \/ pc = "idle"           \* only a commit lands mid-statement
  /\ view' = IF k = "rollback" THEN saved ELSE changes + 2 \* the view it leaves
  /\ saved' = IF k = "rollback" THEN saved ELSE view \* a new savepoint
  /\ stamp' = IF k = Uncounted THEN stamp ELSE stamp + 1 \* counted or not
  /\ changes' = changes + 1                \* one more change
  /\ UNCHANGED <<pc, read, listed, cache, ok>> \* the statement is untouched

\* A statement starts by reading the stamp. If a build is kept under it, the
\* statement is checked against that build at once and ends, loading nothing.
Start ==
  /\ pc = "idle"                           \* no statement is running
  /\ IF cache.stamp = stamp                \* the kept build is this stamp's
       THEN /\ ok' = (ok /\ cache.view = view) \* checked against it now
            /\ UNCHANGED <<pc, read, listed>> \* and the statement is done
       ELSE /\ pc' = "listed"              \* it lists and loads the view
            /\ read' = stamp               \* the stamp it read first
            /\ listed' = view              \* the view it materialized
            /\ UNCHANGED ok                \* nothing checked yet
  /\ UNCHANGED <<view, saved, stamp, changes, cache>> \* nothing else moves

\* The statement builds from what it listed, is checked against that build,
\* and keeps it under the stamp it read first, when that stamp is still
\* current. The broken keeping (StampFirst FALSE) takes the stamp it reads
\* now, after listing, so a change in between is kept under the new stamp.
Finish ==
  /\ pc = "listed"                         \* it has listed the view
  /\ UNCHANGED ok                          \* checked against what it listed
  /\ LET key == IF StampFirst
                  THEN IF read = stamp THEN read ELSE NoStamp \* re-checked
                  ELSE stamp               \* read after listing
     IN cache' = [stamp |-> key, view |-> listed] \* kept for the next one
  /\ pc' = "idle"                          \* the statement is done
  /\ read' = NoStamp                       \* forget the stamp it read
  /\ UNCHANGED <<view, saved, stamp, changes, listed>> \* nothing else moves

\* Each step is a change or a statement's step.
Next == (\E k \in Kinds : Change(k)) \/ Start \/ Finish

\* Every statement is checked against the view the transaction sees.
INV_ServedCurrent == ok

Spec == Init /\ [][Next]_vars
====
