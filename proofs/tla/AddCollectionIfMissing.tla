---- MODULE AddCollectionIfMissing ----
\* The story: an app adds its schema every time it starts. Two requests may
\* add a collection of the same name at once, each with the definition its own
\* SDL gives. A request may ask to add it only if it is missing (KeepSame), or
\* add it the old way (Refuse), which fails on any collection that exists.
\*
\* Each request runs in one transaction. It reads the stored definitions, then
\* decides: create the collection when none is stored; keep the stored one and
\* answer with it when it is the same; refuse when it differs, or when it
\* exists and the request did not ask to keep it. Then it commits. A commit
\* checks that the definitions it read are still what is stored; when another
\* request committed one in between, the commit fails with a conflict.
\*
\* What must never happen: a collection created twice or overwritten; a
\* request answered "kept" with a definition other than its own; a request
\* told "differs" when the stored definition is its own; the old way keeping
\* or comparing anything.
\*
\* Code it models:
\*   crates/database/db/src/collection/ops/add/existing.rs  Sorted::new, the decision
\*     (create, keep, or DefinitionDiffers)
\*   crates/foundation/schema/src/same_definition.rs  same_definition, the compare
\*   crates/database/db/src/collection/ops/create.rs  DB::stage_new_collections reads
\*     the definitions with get_all_collection_versions_with_txn, a validated scan,
\*     and DB::create_collections_atomic commits once
\*   crates/database/db/src/txn/registry/schemas.rs  DbTransactionRegistry::add_collection,
\*     the same decision in an explicit transaction
\*   crates/database/db/src/collection/ops/version.rs  get_all_collection_versions_with_txn,
\*     whose scan is validated (with_validation(true))
EXTENDS Naturals

CONSTANTS
  Reqs,          \* the requests that add the collection
  Defs,          \* the definitions an SDL can give it
  Validated,     \* the commit checks the definitions its decision read
  Compared,      \* keeping compares the definitions before it keeps
  Asked,         \* only a request that asked to keep a collection may keep it
  KeepWrites     \* keeping writes the collection again (a bug when TRUE)

\* "none" stands for no stored definition.
None == "none"

\* What a request can end with.
Results == {"pending", "created", "kept", "differs", "exists", "conflict"}

VARIABLES
  stored,     \* the committed definition of the collection, or None
  creations,  \* how many commits wrote the collection, the one there at start included
  want,       \* want[r] is the definition request r's SDL gives
  mode,       \* mode[r] is "KeepSame" when r asked to add only if missing, else "Refuse"
  seen,       \* seen[r] is the definition r read in its transaction
  pc,         \* pc[r]: "read" before its read, "commit" after it, "done" once answered
  result      \* result[r] is what r was answered

vars == <<stored, creations, want, mode, seen, pc, result>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ stored \in Defs \cup {None}
  /\ creations \in Nat
  /\ want \in [Reqs -> Defs]
  /\ mode \in [Reqs -> {"KeepSame", "Refuse"}]
  /\ seen \in [Reqs -> Defs \cup {None}]
  /\ pc \in [Reqs -> {"read", "commit", "done"}]
  /\ result \in [Reqs -> Results]

\* The collection may or may not exist already, with any definition; every
\* request wants any definition, in either mode; nothing has run yet.
Init ==
  /\ stored \in Defs \cup {None}
  /\ creations = IF stored = None THEN 0 ELSE 1
  /\ want \in [Reqs -> Defs]
  /\ mode \in [Reqs -> {"KeepSame", "Refuse"}]
  /\ seen = [r \in Reqs |-> None]
  /\ pc = [r \in Reqs |-> "read"]
  /\ result = [r \in Reqs |-> "pending"]

\* Request r reads the stored definition in its transaction.
Read(r) ==
  /\ pc[r] = "read"
  /\ seen' = [seen EXCEPT ![r] = stored]
  /\ pc' = [pc EXCEPT ![r] = "commit"]
  /\ UNCHANGED <<stored, creations, want, mode, result>>

\* What r decides from what it read: create when nothing was there; refuse
\* when it did not ask to keep; keep a same one; refuse a different one. With
\* the compare left out, any stored definition is kept. With the ask left out,
\* a request that did not ask to keep is treated as one that did.
Decision(r) ==
  IF seen[r] = None THEN "created"
  ELSE IF Asked /\ mode[r] = "Refuse" THEN "exists"
  ELSE IF ~Compared \/ seen[r] = want[r] THEN "kept"
  ELSE "differs"

\* The decision writes the collection when it creates it, or when a keep
\* writes again.
Writes(r) == Decision(r) = "created" \/ (Decision(r) = "kept" /\ KeepWrites)

\* Request r commits. A validated commit whose read is stale fails with a
\* conflict and writes nothing; otherwise a write lands and r gets its answer.
Commit(r) ==
  /\ pc[r] = "commit"
  /\ pc' = [pc EXCEPT ![r] = "done"]
  /\ IF Validated /\ stored # seen[r]
       THEN /\ result' = [result EXCEPT ![r] = "conflict"]
            /\ UNCHANGED <<stored, creations>>
       ELSE /\ result' = [result EXCEPT ![r] = Decision(r)]
            /\ IF Writes(r)
                 THEN /\ stored' = want[r]
                      /\ creations' = creations + 1
                 ELSE UNCHANGED <<stored, creations>>
  /\ UNCHANGED <<want, mode, seen>>

Next == \E r \in Reqs : Read(r) \/ Commit(r)

\* Every request answered: nothing more happens.
Done == (\A r \in Reqs : pc[r] = "done") /\ UNCHANGED vars

Spec == Init /\ [][Next \/ Done]_vars

\* The collection is written at most once: never created twice, never overwritten.
INV_WrittenOnce == creations <= 1

\* A request answered "kept" got the definition its own SDL gives.
INV_KeptIsSame == \A r \in Reqs : result[r] = "kept" => stored = want[r]

\* A request answered "created" made the definition stored now.
INV_CreatedIsOwn == \A r \in Reqs : result[r] = "created" => stored = want[r]

\* A request told its definition differs really met a different one.
INV_DiffersIsDifferent ==
  \A r \in Reqs : result[r] = "differs" => stored # None /\ stored # want[r]

\* A request that did not ask to keep never keeps and never compares.
INV_RefuseUnchanged ==
  \A r \in Reqs : mode[r] = "Refuse" => result[r] \notin {"kept", "differs"}
====
