---- MODULE CollectionScopeBatch ----
\* The story, in plain words.
\*
\* Node access control (NAC) is on and a collection is its own access-control
\* object. Some requests name more than one collection at once:
\*
\*   - a JSON patch or a DELETE that removes several collections' versions;
\*   - a version delete whose target is a parent collection, which takes the
\*     parent's `@chunk` collections with it, so the deletion set is larger
\*     than the set the caller named;
\*   - `set-migration`, which names a source collection version and a
\*     destination one and writes a lens onto the destination's edge.
\*
\* Each such request is one transaction and all-or-nothing: every target is
\* decided before any target is written, and if any target is refused nothing
\* changes in any of them. Each target is decided by its own authority (its
\* collection's owner, or the permission node-wide), so the owner of A and B
\* may change both while the owner of A alone may change neither of the two
\* together.
\*
\* A target is either Known or Unknown. A Known target names a stored
\* collection, which is its own access-control object: it is decided on that
\* collection (node arm first, then the collection's relations). An Unknown
\* target names no stored collection (a version no build has produced), so it
\* has no collection arm at all and is decided on the node object alone. A
\* migration with one unknown side applies the same rule (fail closed): the
\* known side is decided on its collection and the unknown side needs the node
\* grant, so neither an unknown destination nor an unknown source is reachable
\* on the other side's authority alone.
\*
\* Who acts: one caller's request, moving through its targets one decision at
\* a time, then committing the change once every target has been decided, or
\* refusing it once any target says no.
\*
\* What must never happen:
\*   - a change landing in some of the request's collections but not the
\*     others (not all-or-nothing);
\*   - a target being written that was never decided;
\*   - a refused request changing anything;
\*   - a change committing for a caller some target refused.
\*
\* Rust: crates/database/db/src/collection/ops/version.rs
\* DB::delete_collection_versions_batch_with_txn (the deletion set is expanded
\* with `chunk_versions_to_add` and authorized as a whole before a version is
\* deleted), DB::delete_collection_version_as,
\* DB::delete_collection_versions_batch_as; crates/database/db/src/collection/ops/delete.rs
\* DB::delete_collections_as; crates/database/db/src/definition/patch/mod.rs
\* DB::patch_collection_with_txn (every touched collection before any change);
\* crates/database/db/src/definition/migration/set.rs
\* DB::check_migration_access_in_txn (source then destination, an unknown
\* version needing the node arm), DB::set_migration_in_txn_with_store.
EXTENDS Naturals, TLC \* numbers, and TLC's finite model checking

CONSTANTS
  Targets,  \* the collections one request names, its `@chunk` children included
  Bug,      \* "None" for the real code, else the guard a RED config breaks
  Unknown   \* the targets that name no stored collection

ASSUME Targets # {} \* a request names at least one target
ASSUME Unknown \subseteq Targets \* an unknown target is one of the request's targets

\* The seven bugs a RED config can plant, and the real code.
Bugs == {"None", "WriteBeforeAllChecked", "SkipTarget", "MutateOnRefusal",
         "AnyGrantSuffices", "RefuseWithoutReason",
         "UnknownSkipsNode"} \* the behaviors the model can run
ASSUME Bug \in Bugs

VARIABLES
  allowed,     \* each target's own answer: may this caller change it?
  node_allowed, \* whether the caller holds the permission node-wide
  checked,     \* the targets decided so far, in any order
  mutated,     \* the targets this request changed
  refused,     \* TRUE once a target's answer was no
  done         \* TRUE once the request ended, either way

vars == <<allowed, node_allowed, checked, mutated, refused, done>> \* every variable

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ allowed \in [Targets -> BOOLEAN]  \* one answer per target
  /\ node_allowed \in BOOLEAN          \* a flag
  /\ checked \subseteq Targets          \* decided targets are request targets
  /\ mutated \subseteq Targets          \* changed targets are request targets
  /\ refused \in BOOLEAN                \* a flag
  /\ done \in BOOLEAN                   \* a flag

\* The targets a successful request writes. A delete removes its whole set;
\* a migration only changes its destination's edge, so `WriteSet` is a
\* parameter of the request rather than always `Targets`.
CONSTANT WriteSet
ASSUME WriteSet \in SUBSET Targets

\* The answer to one target's check. A known target is answered by its
\* collection, whose decision has the node arm first and the collection's own
\* relations after it, so either `node_allowed` or `allowed[t]` allows it. An
\* unknown target has no collection behind it, so the real code answers it with
\* the node grant alone, `node_allowed`. The mutant `UnknownSkipsNode` answers
\* an unknown target with `allowed[t]`, the collection arm, so a collection
\* grant alone reaches it.
Answer(t) ==
  IF t \in Unknown                       \* a target with no stored collection
  THEN (IF Bug = "UnknownSkipsNode"      \* the mutant takes the collection arm
        THEN allowed[t] ELSE node_allowed) \* the real code needs the node grant
  ELSE (node_allowed \/ allowed[t])      \* a known target: node arm, then collection

\* The decided targets the request's own answer refused.
DeniedSet == { t \in checked : ~Answer(t) } \* the decided targets whose check said no

\* Nothing has been decided and nothing changed.
Init ==
  /\ allowed \in [Targets -> BOOLEAN]  \* the caller's authority is chosen up front
  /\ node_allowed \in BOOLEAN          \* and the node-wide grant with it
  /\ checked = {}                       \* no target decided yet
  /\ mutated = {}                       \* nothing changed yet
  /\ refused = FALSE                    \* nothing refused yet
  /\ done = FALSE                       \* the request has not ended

\* Decide one target the request has not decided yet. Deciding changes nothing,
\* so only Commit, Refuse or the mutant's WriteUnchecked can change a collection.
Decide(t) ==
  /\ ~done                              \* a finished request decides nothing more
  /\ t \in Targets \ checked            \* a target still to decide
  /\ checked' = checked \cup {t}        \* remember the decision
  /\ refused' = (refused \/ ~Answer(t)) \* a no is remembered
  /\ UNCHANGED <<allowed, node_allowed, mutated, done>> \* deciding writes nothing

\* The request commits: every target was decided, and every one of them said
\* yes, so the whole set changes together.
Commit ==
  /\ ~done                                  \* not finished yet
  /\ (Bug = "WriteBeforeAllChecked"         \* the mutant commits after any decision,
        => checked # {})                    \* ... as soon as one target is decided
  /\ (Bug # "WriteBeforeAllChecked"         \* the real code waits
        => checked = Targets)               \* ... for every target
  /\ (Bug = "AnyGrantSuffices"              \* the mutant ignores the other answers,
        => \E t \in checked : Answer(t))    \* ... but still needs one grant
  /\ (Bug # "AnyGrantSuffices"              \* the real code needs every answer to be yes
        => DeniedSet = {})                  \* ... for every target
  /\ mutated' = (IF Bug = "WriteBeforeAllChecked" \* the mutant writes what it checked
                 THEN checked ELSE WriteSet) \* the real code writes its own set
  /\ done' = TRUE                           \* the request ended
  /\ UNCHANGED <<allowed, node_allowed, checked, refused>> \* a commit decides nothing

\* A target's answer was no, so the request is refused. The real code changes
\* nothing; the mutant wrote every target and keeps it.
\* After the request ends nothing else happens; before it ends, every step must
\* make progress, so a disabled `Commit` leaves a reachable deadlock rather
\* than an accepted state.
Idle ==
  /\ done
  /\ UNCHANGED <<checked, allowed, node_allowed, mutated, done, refused>>

Refuse ==
  /\ ~done                                     \* not finished yet
  /\ (Bug = "RefuseWithoutReason"              \* the mutant refuses for no reason
        \/ DeniedSet # {})                      \* the real code has a denial
  /\ mutated' = (IF Bug = "MutateOnRefusal"     \* the mutant keeps what it wrote
                 THEN Targets ELSE {})          \* the real code changes nothing
  /\ done' = TRUE                               \* the request ended
  /\ refused' = TRUE                            \* and it is recorded as refused
  /\ UNCHANGED <<allowed, node_allowed, checked>> \* a refusal decides nothing

\* A mutant that writes a target it never decided: the request writes the whole
\* set while some target is still undecided.
WriteUnchecked ==
  /\ Bug = "SkipTarget"                        \* only the mutant
  /\ ~done                                    \* not finished yet
  /\ checked # Targets                        \* at least one target undecided
  /\ mutated' = WriteSet                      \* write everything anyway
  /\ done' = TRUE                             \* the request ended
  /\ UNCHANGED <<allowed, node_allowed, checked, refused>> \* it decided nothing more

Next == (\E t \in Targets : Decide(t)) \/ Commit \/ Refuse \/ WriteUnchecked \/ Idle \* one step
Spec == Init /\ [][Next]_vars \* a finished request may remain still

\* All-or-nothing: a request that changed anything changed every target it
\* was meant to write.
INV_AllOrNothing == mutated = {} \/ mutated = WriteSet

\* No target is written before it was decided.
INV_NoWriteWithoutCheck == mutated \subseteq checked

\* A refused request changes nothing.
INV_RefusalPreserves == refused => mutated = {}

\* A change commits only when every target's own check said yes.
INV_CommittedGranted == mutated # {} => DeniedSet = {} /\ checked = Targets

\* A finished request changed exactly what its outcome says: a success writes
\* its whole write set, and a refusal writes nothing.
INV_Finishes == done => (refused => mutated = {}) /\ (~refused => mutated = WriteSet)

\* A request ends refused only when some target's own check said no.
INV_RefusalHasReason == refused => DeniedSet # {}

\* A change that reaches a target with no stored collection needs the
\* permission node-wide: no collection grant alone can carry an unknown
\* target into a committed write (`defra.acp.nac_collection_scope.set_migration`,
\* `DB::check_migration_access_in_txn`'s one-unknown-side arm).
INV_UnknownNeedsNode == mutated # {} => (Unknown = {} \/ node_allowed)

====
