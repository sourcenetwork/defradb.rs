---- MODULE AddCollectionIfMissing ----
\* The story: an app adds its schema every time it starts. Two requests may
\* add a collection of the same name at once, each with the definition its own
\* SDL gives. A request may ask to add it only if it is missing: on its own
\* (KeepSame) or in an explicit transaction (KeepInTxn). Or it adds it the old
\* way (Refuse), which fails on any collection that exists. A request may also
\* bring a second, new collection that relates to the first. A KeepSame request
\* may bring only that second one (defines is FALSE): its SDL relates to the
\* first collection and leaves its definition to the store. The second one may
\* be there already too, and be deleted while the request runs.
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
\* another one runs once it was. Telling it can fail. The request is refused
\* for that only when a later attempt still has to tell it of the same thing,
\* because another caller may have added it meanwhile.
\*
\* A deletion hides a collection from transactions that began before it. A
\* request that created the collection makes it visible again once it commits;
\* a request that kept it does not, since a deletion may have come after.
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
\* request refused for a registration it no longer owes; a kept collection made
\* visible again after its deletion; a request that prepares its SDL forever;
\* a collection created under a policy its caller lacks the author of; a
\* request refused for a policy on a collection it only keeps.
\*
\* The engine runs a lost attempt again up to its retry budget (Losses). The
\* promise about conflicts is for a budget that outlasts the commits that beat
\* the request; a request past it is told so, as any write is.
\*
\* Code it models:
\*   crates/database/db/src/collection/ops/add/if_missing.rs  DB::add_collections_prepared,
\*     the preparations and their budget, and attempt_beside, one attempt; prepare_beside, the parse against what was read; targets, what
\*     an SDL only relates to
\*   crates/database/db/src/txn/attempt.rs  DB::transact_db_or_end, which runs a lost
\*     attempt again through Store::transact_retry
\*   crates/foundation/schema/src/kept.rs  KeptCollections, what an SDL is prepared with
\*   crates/database/db/src/collection/ops/add/existing.rs  Sorted::new, the decision
\*     (create, keep, or DefinitionDiffers)
\*   crates/foundation/schema/src/same_definition.rs  same_definition, the compare
\*   crates/database/db/src/collection/ops/add/mod.rs  DB::check_policies, which runs
\*     DB::validate_policy_attachment for every @policy unless the SDL keeps that
\*     collection, and DB::validate_resource_interface for all of them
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
  RegistersFirst, \* access control is told before the attempt that commits
  ChecksTargets, \* an attempt also checks the collections its SDL only relates to
  KnowsWhat,     \* a failed registration counts only while it is still owed
  LiftsKept,     \* a kept collection is made visible again (a bug when TRUE)
  MayFail,       \* access control may refuse to be told
  ChecksAuthor,  \* the add checks each @policy's author (a bug when FALSE)
  SkipsKept,     \* it skips that check for a collection the SDL keeps (a bug when FALSE)
  AuthorFirst,   \* the requests whose caller may attach the first collection's policy
  AuthorSecond   \* the requests whose caller may attach the second collection's policy

\* "none" stands for no stored collection: no definition and no ID.
None == [def |-> "none", id |-> "none"]

\* A stored collection: its definition, and whether its ID is the one its SDL
\* parses to or the one it had before it was patched.
Colls == [def : Defs, id : {"parsed", "patched"}]

\* What a request can ask for.
Modes == {"KeepSame", "KeepInTxn", "Refuse"}

\* What a request can end with.
Results == {"pending", "created", "kept", "differs", "exists", "conflict", "changing",
            "added", "missing", "refused", "unauthorized"}

\* What access control can be told about: the collection, and the new one.
Objects == {"first", "second"}

VARIABLES
  stored,     \* the committed collection, or None
  creations,  \* how many commits wrote the stored collection, the one there at start included
  epoch,      \* how many definitions were committed: what a validated commit checks
  flips,      \* how many changes other callers may still make
  want,       \* want[r] is the definition request r's SDL gives
  mode,       \* mode[r] is what r asked for
  adds,       \* adds[r] says whether r also brings a new collection
  defines,    \* defines[r] says whether r's SDL defines the first collection
  there,      \* there[r] says whether r's second collection is stored
  sees,       \* sees[r] says whether r's attempt read its second collection
  prepared,   \* prepared[r] is the stored collection r's SDL was prepared with
  rounds,     \* rounds[r] is how many times r prepared its SDL again
  lost,       \* lost[r] is how many commits r lost since it last prepared
  told,       \* told[r] is what r told access control about
  failed,     \* failed[r] is what access control refused to be told about
  blamed,     \* blamed[r] says r was refused for something it still owed
  lifted,     \* lifted[r] says r made the first collection visible again
  seen,       \* seen[r] is the collection r read in its attempt
  seenAt,     \* seenAt[r] is the epoch r read at
  preparedSecond, \* preparedSecond[r] is whether r's second collection was stored when prepared
  pc,         \* pc[r]: "prepare", "read", "register", "commit", then "done" once answered
  result,     \* result[r] is what r was answered
  got,        \* got[r] is the collection that was stored when r was answered
  hashed      \* hashed[r] is the ID r's new collection was hashed with

vars == <<stored, creations, epoch, flips, want, mode, adds, prepared, rounds,
          lost, told, failed, blamed, lifted, defines, there, sees, seen, seenAt,
          preparedSecond, pc, result, got, hashed>>

\* What a request asked for, which never changes.
asked == <<want, mode, adds, defines>>

\* What only the steps that tell access control, and the commit, change.
side == <<failed, blamed, lifted, sees>>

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
  /\ told \in [Reqs -> SUBSET Objects]
  /\ failed \in [Reqs -> SUBSET Objects]
  /\ blamed \in [Reqs -> BOOLEAN]
  /\ lifted \in [Reqs -> BOOLEAN]
  /\ there \in [Reqs -> BOOLEAN]
  /\ sees \in [Reqs -> BOOLEAN]
  /\ defines \in [Reqs -> BOOLEAN]
  /\ seen \in [Reqs -> Colls \cup {None}]
  /\ seenAt \in [Reqs -> Nat]
  /\ pc \in [Reqs -> {"prepare", "read", "register", "commit", "done"}]
  /\ result \in [Reqs -> Results]
  /\ got \in [Reqs -> Colls \cup {None}]
  /\ hashed \in [Reqs -> {"none", "parsed", "patched"}]
  /\ preparedSecond \in [Reqs -> BOOLEAN]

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
  \* Only a KeepSame request may leave the first collection out, and it brings the second.
  /\ defines \in [Reqs -> BOOLEAN]
  /\ \A r \in Reqs : ~defines[r] => mode[r] = "KeepSame" /\ adds[r]
  \* Only a KeepSame request's second collection may be there already.
  /\ there \in [Reqs -> BOOLEAN]
  /\ \A r \in Reqs : there[r] => mode[r] = "KeepSame" /\ adds[r]
  /\ sees = there
  /\ prepared = [r \in Reqs |-> None]
  /\ rounds = [r \in Reqs |-> 0]
  /\ lost = [r \in Reqs |-> 0]
  /\ told = [r \in Reqs |-> {}]
  /\ failed = [r \in Reqs |-> {}]
  /\ blamed = [r \in Reqs |-> FALSE]
  /\ lifted = [r \in Reqs |-> FALSE]
  /\ seen = [r \in Reqs |-> None]
  /\ seenAt = [r \in Reqs |-> 0]
  /\ preparedSecond = [r \in Reqs |-> there[r]]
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
  /\ UNCHANGED <<asked, side, there, prepared, preparedSecond, rounds, lost, told, seen, seenAt,
                 pc, result, got, hashed>>

\* Another caller deletes r's second collection.
DeleteSecond(r) ==
  /\ flips > 0 /\ there[r]
  /\ flips' = flips - 1
  /\ epoch' = epoch + 1
  /\ there' = [there EXCEPT ![r] = FALSE]
  /\ UNCHANGED <<stored, creations, asked, side, prepared, preparedSecond, rounds, lost, told, seen,
                 seenAt, pc, result, got, hashed>>

\* Whether the @policy's author refuses r at this preparation: the check runs
\* per collection, unless the request keeps that collection (mode # "Refuse")
\* of a name the store has, which it decides before choosing to keep or refuse
\* the stored one. It passes for an author or an add-dac-policy holder. A kept
\* name whose definition differs is refused by the definition compare
\* (`DefinitionDiffers`) rather than by this check; both leave nothing bound,
\* which is all the invariants below ask.
AuthorRefusesFirst(r, base) ==
  ChecksAuthor /\ defines[r] /\ r \notin AuthorFirst
    /\ ~(SkipsKept /\ mode[r] # "Refuse" /\ base # None)
AuthorRefusesSecond(r, base) ==
  ChecksAuthor /\ adds[r] /\ r \notin AuthorSecond
    /\ ~(SkipsKept /\ mode[r] # "Refuse" /\ base)
AuthorRefuses(r, first, second) ==
  AuthorRefusesFirst(r, first) \/ AuthorRefusesSecond(r, second)


\* Request r prepares its SDL with the collections the node knows now. Only a
\* KeepSame request prepares with what it may keep. An SDL that relates to a
\* collection it does not define does not parse while none is stored.
Prepare(r) ==
  /\ pc[r] = "prepare"
  /\ prepared' = [prepared EXCEPT ![r] = IF mode[r] = "KeepSame" THEN stored ELSE None]
  /\ preparedSecond' = [preparedSecond EXCEPT ![r] = there[r]]
  /\ IF ~defines[r] /\ stored = None
       THEN /\ result' = [result EXCEPT ![r] = "missing"]
            /\ pc' = [pc EXCEPT ![r] = "done"]
       ELSE IF mode[r] # "KeepInTxn" /\ AuthorRefuses(r, IF mode[r] = "KeepSame" THEN stored ELSE None, there[r])
            THEN /\ result' = [result EXCEPT ![r] = "unauthorized"]
                 /\ pc' = [pc EXCEPT ![r] = "done"]
            ELSE /\ pc' = [pc EXCEPT ![r] = "read"]
                 /\ UNCHANGED result
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, side, there, rounds, lost, told, seen,
                 seenAt, got, hashed>>

\* Whether r's attempt must end because what it read is not what its SDL was
\* prepared with.
Stale(r) ==
  /\ Reprepares /\ mode[r] = "KeepSame"
  /\ ( (IF defines[r] THEN prepared[r] # stored
        \* Only its ID matters to an SDL that does not define it.
        ELSE ChecksTargets /\ prepared[r].id # stored.id)
       \/ (adds[r] /\ preparedSecond[r] # there[r]) )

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
                   /\ UNCHANGED <<prepared, preparedSecond, rounds, lost, seen, seenAt>>
              ELSE /\ prepared' = [prepared EXCEPT ![r] = stored]
                   /\ preparedSecond' = [preparedSecond EXCEPT ![r] = there[r]]
                   /\ rounds' = [rounds EXCEPT ![r] = @ + 1]
                   /\ lost' = [lost EXCEPT ![r] = 0]
                   /\ IF ~defines[r] /\ stored = None
                        THEN /\ result' = [result EXCEPT ![r] = "missing"]
                             /\ pc' = [pc EXCEPT ![r] = "done"]
                        ELSE IF AuthorRefuses(r, stored, there[r])
                             THEN /\ result' = [result EXCEPT ![r] = "unauthorized"]
                                  /\ pc' = [pc EXCEPT ![r] = "done"]
                             ELSE UNCHANGED <<result, pc>>
                   /\ UNCHANGED <<seen, seenAt>>
       ELSE /\ seen' = [seen EXCEPT ![r] = stored]
            /\ seenAt' = [seenAt EXCEPT ![r] = epoch]
            /\ prepared' = [prepared EXCEPT ![r] =
                              IF mode[r] = "KeepInTxn" THEN stored ELSE @]
            /\ preparedSecond' = [preparedSecond EXCEPT ![r] =
                                   IF mode[r] = "KeepInTxn" THEN there[r] ELSE @]
            /\ IF mode[r] = "KeepInTxn" /\ AuthorRefuses(r, stored, there[r])
                 THEN /\ result' = [result EXCEPT ![r] = "unauthorized"]
                      /\ pc' = [pc EXCEPT ![r] = "done"]
                 ELSE /\ result' = result
                      /\ pc' = [pc EXCEPT ![r] = "commit"]
            /\ UNCHANGED <<rounds, lost>>
  /\ sees' = [sees EXCEPT ![r] = IF Stale(r) THEN @ ELSE there[r]]
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, failed, blamed, lifted, there, told, got,
                 hashed>>

\* What r decides from what it read: create when nothing was there; refuse
\* when it did not ask to keep; keep a same one; refuse a different one. With
\* the compare left out, any stored definition is kept. With the ask left out,
\* a request that did not ask to keep is treated as one that did. A request
\* that does not define the collection only adds the second one.
Decision(r) ==
  IF ~defines[r] THEN "added"
  ELSE IF seen[r] = None THEN "created"
  ELSE IF Asked /\ mode[r] = "Refuse" THEN "exists"
  ELSE IF ~Compared \/ seen[r].def = want[r] THEN "kept"
  ELSE "differs"

\* The decision writes the collection when it creates it, or when a keep
\* writes again.
Writes(r) == Decision(r) = "created" \/ (Decision(r) = "kept" /\ KeepWrites)

\* The decision creates the second collection, which r read as missing.
AddsSecond(r) == adds[r] /\ ~sees[r] /\ Decision(r) \in {"created", "kept", "added"}

\* The decision creates something: the collection, or the new one beside it.
Creates(r) == Writes(r) \/ AddsSecond(r)

\* What access control must know before r commits.
Owed(r) ==
  (IF Decision(r) = "created" THEN {"first"} ELSE {})
    \cup (IF AddsSecond(r) THEN {"second"} ELSE {})

\* The ID r's new collection is hashed with: the one its SDL was prepared to
\* keep, else the one its SDL parses to.
PreparedId(r) == IF prepared[r] = None THEN "parsed" ELSE prepared[r].id

\* A KeepSame attempt that creates something access control was not told about
\* ends, and access control is told outside of it.
MustTell(r) == RegistersFirst /\ mode[r] = "KeepSame" /\ ~(Owed(r) \subseteq told[r])

\* Whether an earlier failure to tell access control refuses r now: only one
\* about something r still has to tell it, unless the guard is off.
Blocked(r) ==
  IF KnowsWhat THEN (failed[r] \cap (Owed(r) \ told[r])) # {} ELSE failed[r] # {}

\* The attempt ends without writing so that access control can be told, or the
\* request is refused because telling it failed before.
EndToTell(r) ==
  /\ pc[r] = "commit"
  /\ MustTell(r)
  /\ IF Blocked(r)
       THEN /\ result' = [result EXCEPT ![r] = "refused"]
            /\ blamed' = [blamed EXCEPT ![r] = (failed[r] \cap (Owed(r) \ told[r])) # {}]
            /\ pc' = [pc EXCEPT ![r] = "done"]
       ELSE /\ pc' = [pc EXCEPT ![r] = "register"]
            /\ UNCHANGED <<result, blamed>>
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, failed, lifted, sees, there, prepared,
                 preparedSecond, rounds, lost, told, seen, seenAt, got, hashed>>

\* Access control is told what r owes, all of it or, when it may fail, a part
\* of it, and r runs another attempt.
Register(r) ==
  /\ pc[r] = "register"
  /\ \E done \in (IF MayFail THEN SUBSET (Owed(r) \ told[r]) ELSE {Owed(r) \ told[r]}) :
       /\ told' = [told EXCEPT ![r] = @ \cup done]
       /\ failed' = [failed EXCEPT ![r] = @ \cup ((Owed(r) \ told[r]) \ done)]
  /\ pc' = [pc EXCEPT ![r] = "read"]
  /\ UNCHANGED <<stored, creations, epoch, flips, asked, blamed, lifted, sees, there, prepared,
                 preparedSecond, rounds, lost, seen, seenAt, result, got, hashed>>

\* An attempt that creates something commits only when nothing was committed
\* since it read.
Lost(r) == Validated /\ Creates(r) /\ epoch # seenAt[r]

\* Request r's attempt ends. A policy its caller may not attach refuses it
\* before anything is written. A lost KeepSame commit decides again in a fresh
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
            /\ UNCHANGED <<stored, creations, epoch, got, hashed, lifted, there>>
       ELSE /\ result' = [result EXCEPT ![r] = Decision(r)]
            /\ pc' = [pc EXCEPT ![r] = "done"]
            /\ IF Writes(r)
                 THEN /\ stored' = [def |-> want[r], id |-> "parsed"]
                      /\ creations' = creations + 1
                 ELSE UNCHANGED <<stored, creations>>
            /\ epoch' = IF Creates(r) THEN epoch + 1 ELSE epoch
            /\ got' = [got EXCEPT ![r] = IF Creates(r) THEN stored' ELSE seen[r]]
            /\ hashed' = [hashed EXCEPT ![r] =
                            IF AddsSecond(r) THEN PreparedId(r) ELSE "none"]
            /\ there' = [there EXCEPT ![r] = @ \/ AddsSecond(r)]
            /\ lifted' = [lifted EXCEPT ![r] = \/ Decision(r) = "created"
                                               \/ LiftsKept /\ Decision(r) = "kept"]
            /\ UNCHANGED lost
  /\ UNCHANGED <<flips, asked, failed, blamed, sees, prepared, preparedSecond, rounds, told, seen,
                 seenAt>>

Next ==
  \/ Flip
  \/ \E r \in Reqs : DeleteSecond(r)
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
    mode[r] = "KeepSame" =>
      /\ result[r] = "created" => "first" \in told[r]
      /\ hashed[r] # "none" => "second" \in told[r]

\* A request was refused only for telling access control of something it still
\* had to tell it.
INV_RefusedForOwed == \A r \in Reqs : result[r] = "refused" => blamed[r]

\* Only a request that created the first collection made it visible again.
INV_LiftsOnlyCreated == \A r \in Reqs : lifted[r] => result[r] = "created"

\* A collection was created only under a policy its caller may attach: the
\* first when it is created, the second when it is hashed and added.
INV_NoUnauthoredAttach ==
  \A r \in Reqs :
    /\ result[r] = "created" => r \in AuthorFirst
    /\ hashed[r] # "none" => r \in AuthorSecond

\* A request that only keeps collections is not refused for the policy's
\* author: it attaches nothing. A mixed request that keeps one and creates
\* another may be refused for the one it attaches.
INV_KeptAnswered ==
  \A r \in Reqs :
    (mode[r] # "Refuse" /\ prepared[r] # None
       /\ ~(adds[r] /\ ~preparedSecond[r]))
    => result[r] # "unauthorized"

\* A request never prepares its SDL again more often than its budget allows.
INV_PreparesBounded == \A r \in Reqs : rounds[r] <= Budget
====
