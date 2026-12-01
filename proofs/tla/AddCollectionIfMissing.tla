---- MODULE AddCollectionIfMissing ----
\* The story: an app adds its schema every time it starts. Two requests may
\* add a collection of the same name at once, each with the definition its own
\* SDL gives. A request may ask to add it only if it is missing: on its own
\* (KeepSame) or in an explicit transaction (KeepInTxn). Or it adds it the old
\* way (Refuse), which fails on any collection that exists. A request may also
\* bring a second, new collection that relates to the first.
\*
\* A collection's ID is a hash, and a relation hashes the ID of the collection
\* it points to. A stored collection that was patched keeps an ID its SDL no
\* longer parses to. So before its transaction a KeepSame request prepares its
\* SDL with the stored collections it will keep, and the new collection is
\* hashed with the ID the kept one has.
\*
\* Then the request runs an attempt: one transaction that reads the stored
\* definitions and decides. When what it read is not what the SDL was prepared
\* with, the attempt ends, and the SDL is prepared again with what was read.
\* Else it creates the collection when none is stored; keeps the stored one and
\* answers with it when it is the same; refuses when it differs, or when it
\* exists and the request did not ask to keep it. A document access control
\* that cannot join the transaction is told about a new collection before the
\* attempt that commits it: the attempt that finds it was not told ends, and
\* another one runs once it was.
\*
\* An attempt that writes commits only when no other definition was committed
\* since it read. Otherwise the commit is lost: a KeepSame request decides again
\* in a fresh attempt, and any other request is told of the conflict. An
\* attempt that writes nothing answers with what it read.
\*
\* Other callers also change the collection: they add it and patch it, or they
\* delete it.
\*
\* What must never happen: a collection created twice or overwritten; a
\* request answered "kept" with a definition other than its own; a request
\* told "differs" when the stored definition is its own; the old way keeping
\* or comparing anything; a KeepSame request told of a conflict instead of
\* deciding again; a new collection hashed with an ID its stored relation does
\* not name; a new collection committed before access control was told; a
\* request that prepares its SDL forever.
\*
\* The engine runs a lost attempt again up to its retry budget (Losses). The
\* promise about conflicts is for a budget that outlasts the commits that beat
\* the request; a request past it is told so, as any write is.
\*
\* Code it models:
\*   crates/database/db/src/collection/ops/add/if_missing.rs  DB::add_missing_collections,
\*     the preparations and their budget, and attempt_missing, one attempt
\*   crates/database/db/src/txn/attempt.rs  DB::transact_db_or_end, which runs a lost
\*     attempt again through Store::transact_retry
\*   crates/foundation/schema/src/kept.rs  KeptCollections, what an SDL is prepared with
\*   crates/database/db/src/collection/ops/add/existing.rs  Sorted::new, the decision
\*     (create, keep, or DefinitionDiffers)
\*   crates/foundation/schema/src/same_definition.rs  same_definition, the compare
\*   crates/database/db/src/collection/ops/create.rs  DB::stage_beside stages the new
\*     collections; DB::create_collections_atomic, the old way, commits once
\*   crates/database/db/src/txn/mod.rs  DbTxn::join_collection_acp_registrations, which
\*     returns the registrations that cannot join the transaction
\*   crates/database/db/src/txn/registry/schemas.rs  DbTransactionRegistry::add_collection,
\*     the same decision in an explicit transaction, prepared with what it read
\*   crates/database/db/src/collection/ops/version.rs  get_all_collection_versions_with_txn,
\*     whose scan is validated (with_validation(true))
EXTENDS Naturals

CONSTANTS
  Reqs,          \* the requests that add the collection
  Defs,          \* the definitions an SDL can give it
  Flips,         \* how many times other callers change the collection
  Losses,        \* how many lost commits the engine runs again
  Budget,        \* how many times an SDL is prepared again
  Validated,     \* the commit checks the definitions its decision read
  Compared,      \* keeping compares the definitions before it keeps
  Asked,         \* only a request that asked to keep a collection may keep it
  KeepWrites,    \* keeping writes the collection again (a bug when TRUE)
  Retries,       \* a lost KeepSame commit decides again
  Reprepares,    \* an attempt checks what its SDL was prepared with
  Bounded,       \* the preparations are counted against the budget
  RegistersFirst \* access control is told before the attempt that commits

\* "none" stands for no stored collection: no definition and no ID.
None == [def |-> "none", id |-> "none"]

\* A stored collection: its definition, and whether its ID is the one its SDL
\* parses to or the one it had before it was patched.
Colls == [def : Defs, id : {"parsed", "patched"}]

\* What a request can ask for.
Modes == {"KeepSame", "KeepInTxn", "Refuse"}

\* What a request can end with.
Results == {"pending", "created", "kept", "differs", "exists", "conflict", "changing"}

VARIABLES
  stored,     \* the committed collection, or None
  creations,  \* how many commits wrote the stored collection, the one there at start included
  epoch,      \* how many definitions were committed: what a validated commit checks
  flips,      \* how many changes other callers may still make
  want,       \* want[r] is the definition request r's SDL gives
  mode,       \* mode[r] is what r asked for
  adds,       \* adds[r] says whether r also brings a new collection
  prepared,   \* prepared[r] is the stored collection r's SDL was prepared with
  rounds,     \* rounds[r] is how many times r prepared its SDL again
  lost,       \* lost[r] is how many commits r lost since it last prepared
  told,       \* told[r] says access control knows what r creates
  seen,       \* seen[r] is the collection r read in its attempt
  seenAt,     \* seenAt[r] is the epoch r read at
  pc,         \* pc[r]: "prepare", "read", "register", "commit", then "done" once answered
  result,     \* result[r] is what r was answered
  got,        \* got[r] is the collection that was stored when r was answered
  hashed      \* hashed[r] is the ID r's new collection was hashed with

vars == <<stored, creations, epoch, flips, want, mode, adds, prepared, rounds,
          lost, told, seen, seenAt, pc, result, got, hashed>>

\* What a request asked for, which never changes.
asked == <<want, mode, adds>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ stored \in Colls \cup {None}
  /\ creations \in Nat
  /\ epoch \in Nat
  /\ flips \in 0..Flips
  /\ want \in [Reqs -> Defs]
  /\ mode \in [Reqs -> Modes]
  /\ adds \in [Reqs -> BOOLEAN]
  /\ prepared \in [Reqs -> Colls \cup {None}]
  /\ rounds \in [Reqs -> Nat]
  /\ lost \in [Reqs -> Nat]
  /\ told \in [Reqs -> BOOLEAN]
  /\ seen \in [Reqs -> Colls \cup {None}]
  /\ seenAt \in [Reqs -> Nat]
  /\ pc \in [Reqs -> {"prepare", "read", "register", "commit", "done"}]
  /\ result \in [Reqs -> Results]
  /\ got \in [Reqs -> Colls \cup {None}]
  /\ hashed \in [Reqs -> {"none", "parsed", "patched"}]

\* The collection may or may not exist already, with any definition and either
\* kind of ID; every request wants any definition, in any mode, with or without
\* a new collection beside it; nothing has run yet.
Init ==
  /\ stored \in Colls \cup {None}
  /\ creations = IF stored = None THEN 0 ELSE 1
  /\ epoch = 0
  /\ flips = Flips
  /\ want \in [Reqs -> Defs]
  /\ mode \in [Reqs -> Modes]
  /\ adds \in [Reqs -> BOOLEAN]
  /\ prepared = [r \in Reqs |-> None]
  /\ rounds = [r \in Reqs |-> 0]
  /\ lost = [r \in Reqs |-> 0]
  /\ told = [r \in Reqs |-> FALSE]
  /\ seen = [r \in Reqs |-> None]
  /\ seenAt = [r \in Reqs |-> 0]
  /\ pc = [r \in Reqs |-> "prepare"]
  /\ result = [r \in Reqs |-> "pending"]
  /\ got = [r \in Reqs |-> None]
  /\ hashed = [r \in Reqs |-> "none"]

\* Another caller adds the collection and patches it, so it keeps an ID its SDL
\* does not parse to, or deletes it.
Flip ==
  /\ flips > 0
  /\ flips' = flips - 1
  /\ epoch' = epoch + 1
  /\ IF stored = None
       THEN /\ \E d \in Defs : stored' = [def |-> d, id |-> "patched"]
            /\ creations' = 1
       ELSE /\ stored' = None
            /\ creations' = 0
  /\ UNCHANGED <<asked, prepared, rounds, lost, told, seen, seenAt, pc, result, got, hashed>>

\* Request r prepares its SDL with the collections the node knows now. Only a
\* KeepSame request prepares with what it may keep.
Prepare(r) ==
  /\ pc[r] = "prepare"
  /\ prepared' = [prepared EXCEPT ![r] = IF mode[r] = "KeepSame" THEN stored ELSE None]
  /\ pc' = [pc EXCEPT ![r] = "read"]
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, rounds, lost, told, seen, seenAt,
                 result, got, hashed>>

\* Whether r's attempt must end because what it read is not what its SDL was
\* prepared with.
Stale(r) == Reprepares /\ mode[r] = "KeepSame" /\ prepared[r] # stored

\* Request r starts an attempt and reads the stored collections. A stale
\* preparation ends the attempt: the SDL is prepared again with what was read,
\* or the request is told the collections kept changing once its budget is
\* spent. In an explicit transaction the SDL is prepared with what was read.
Read(r) ==
  /\ pc[r] = "read"
  /\ IF Stale(r)
       THEN IF Bounded /\ rounds[r] >= Budget
              THEN /\ result' = [result EXCEPT ![r] = "changing"]
                   /\ pc' = [pc EXCEPT ![r] = "done"]
                   /\ UNCHANGED <<prepared, rounds, lost, seen, seenAt>>
              ELSE /\ prepared' = [prepared EXCEPT ![r] = stored]
                   /\ rounds' = [rounds EXCEPT ![r] = @ + 1]
                   /\ lost' = [lost EXCEPT ![r] = 0]
                   /\ UNCHANGED <<result, pc, seen, seenAt>>
       ELSE /\ seen' = [seen EXCEPT ![r] = stored]
            /\ seenAt' = [seenAt EXCEPT ![r] = epoch]
            /\ prepared' = [prepared EXCEPT ![r] =
                              IF mode[r] = "KeepInTxn" THEN stored ELSE @]
            /\ pc' = [pc EXCEPT ![r] = "commit"]
            /\ UNCHANGED <<result, rounds, lost>>
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, told, got, hashed>>

\* What r decides from what it read: create when nothing was there; refuse
\* when it did not ask to keep; keep a same one; refuse a different one. With
\* the compare left out, any stored definition is kept. With the ask left out,
\* a request that did not ask to keep is treated as one that did.
Decision(r) ==
  IF seen[r] = None THEN "created"
  ELSE IF Asked /\ mode[r] = "Refuse" THEN "exists"
  ELSE IF ~Compared \/ seen[r].def = want[r] THEN "kept"
  ELSE "differs"

\* The decision writes the collection when it creates it, or when a keep
\* writes again.
Writes(r) == Decision(r) = "created" \/ (Decision(r) = "kept" /\ KeepWrites)

\* The decision creates something: the collection, or the new one beside it.
Creates(r) == Writes(r) \/ (adds[r] /\ Decision(r) = "kept")

\* The ID r's new collection is hashed with: the one its SDL was prepared to
\* keep, else the one its SDL parses to.
PreparedId(r) == IF prepared[r] = None THEN "parsed" ELSE prepared[r].id

\* A KeepSame attempt that creates something access control was not told about
\* ends, and access control is told outside of it.
MustTell(r) == RegistersFirst /\ mode[r] = "KeepSame" /\ Creates(r) /\ ~told[r]

\* The attempt ends without writing so that access control can be told.
EndToTell(r) ==
  /\ pc[r] = "commit"
  /\ MustTell(r)
  /\ pc' = [pc EXCEPT ![r] = "register"]
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, prepared, rounds, lost, told, seen,
                 seenAt, result, got, hashed>>

\* Access control is told, and r runs another attempt.
Register(r) ==
  /\ pc[r] = "register"
  /\ told' = [told EXCEPT ![r] = TRUE]
  /\ pc' = [pc EXCEPT ![r] = "read"]
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, prepared, rounds, lost, seen, seenAt,
                 result, got, hashed>>

\* An attempt that creates something commits only when nothing was committed
\* since it read.
Lost(r) == Validated /\ Creates(r) /\ epoch # seenAt[r]

\* Request r's attempt ends. A lost KeepSame commit decides again in a fresh
\* attempt while the engine's budget lasts; any other lost commit is a conflict.
\* Otherwise what it creates is written and r gets its answer.
Commit(r) ==
  /\ pc[r] = "commit"
  /\ ~MustTell(r)
  /\ IF Lost(r)
       THEN /\ IF Retries /\ mode[r] = "KeepSame" /\ lost[r] < Losses
                 THEN /\ lost' = [lost EXCEPT ![r] = @ + 1]
                      /\ pc' = [pc EXCEPT ![r] = "read"]
                      /\ UNCHANGED result
                 ELSE /\ result' = [result EXCEPT ![r] = "conflict"]
                      /\ pc' = [pc EXCEPT ![r] = "done"]
                      /\ UNCHANGED lost
            /\ UNCHANGED <<stored, creations, epoch, got, hashed>>
       ELSE /\ result' = [result EXCEPT ![r] = Decision(r)]
            /\ pc' = [pc EXCEPT ![r] = "done"]
            /\ IF Writes(r)
                 THEN /\ stored' = [def |-> want[r], id |-> "parsed"]
                      /\ creations' = creations + 1
                 ELSE UNCHANGED <<stored, creations>>
            /\ epoch' = IF Creates(r) THEN epoch + 1 ELSE epoch
            /\ got' = [got EXCEPT ![r] = IF Creates(r) THEN stored' ELSE seen[r]]
            /\ hashed' = [hashed EXCEPT ![r] =
                            IF adds[r] /\ Creates(r) THEN PreparedId(r) ELSE "none"]
            /\ UNCHANGED lost
  /\ UNCHANGED <<flips, asked, prepared, rounds, told, seen, seenAt>>

Next ==
  \/ Flip
  \/ \E r \in Reqs : Prepare(r) \/ Read(r) \/ EndToTell(r) \/ Register(r) \/ Commit(r)

\* Every request answered: nothing more happens.
Done == (\A r \in Reqs : pc[r] = "done") /\ UNCHANGED vars

Spec == Init /\ [][Next \/ Done]_vars

\* The stored collection was written at most once: never created twice, never
\* overwritten.
INV_WrittenOnce == creations <= 1

\* A request answered "kept" got the definition its own SDL gives.
INV_KeptIsSame == \A r \in Reqs : result[r] = "kept" => got[r].def = want[r]

\* A request answered "created" made the definition that was stored then.
INV_CreatedIsOwn == \A r \in Reqs : result[r] = "created" => got[r].def = want[r]

\* A request told its definition differs really met a different one.
INV_DiffersIsDifferent ==
  \A r \in Reqs : result[r] = "differs" => got[r] # None /\ got[r].def # want[r]

\* A request that did not ask to keep never keeps and never compares.
INV_RefuseUnchanged ==
  \A r \in Reqs : mode[r] = "Refuse" => result[r] \notin {"kept", "differs"}

\* A KeepSame request that lost its commit decided again: it never ends in a
\* conflict.
INV_KeepSameNeverConflicts ==
  \A r \in Reqs : mode[r] = "KeepSame" => result[r] # "conflict"

\* A new collection was hashed with the ID of the collection that is stored
\* under the name it relates to.
INV_HashedWithStored == \A r \in Reqs : hashed[r] # "none" => hashed[r] = got[r].id

\* A KeepSame request committed only what access control was told about.
INV_ToldBeforeCommit ==
  \A r \in Reqs :
    (mode[r] = "KeepSame" /\ result[r] \in {"created", "kept"}
       /\ (result[r] = "created" \/ adds[r])) => told[r]

\* A request never prepares its SDL again more often than its budget allows.
INV_PreparesBounded == \A r \in Reqs : rounds[r] <= Budget
====
