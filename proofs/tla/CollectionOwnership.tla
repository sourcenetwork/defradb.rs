---- MODULE CollectionOwnership ----         \* the model's name
\* The story, in plain words.
\*
\* Node access control (NAC) is on. A collection is its own access-control
\* object, keyed by the collection's stable ID, with two relations: `owner`
\* and `reader`. The owner holds every permission on the collection; a
\* reader holds only the reads (`get-collection` and `read-document`).
\*
\* Who may do what on a collection is the union of two arms. The node arm is
\* the same permission on the node object, so a node-wide grant works on
\* every collection; an anonymous caller acts as the wildcard, which holds
\* only what a config grants it. A DID holding the node `admin` relation
\* holds every node permission, because the policy makes every permission
\* `this + owner + admin`, so admin is a node-wide grant of them all. The
\* collection arm is the relations stored on that collection. The
\* collection's parent is always the node, but no
\* parent tuple is stored: the check knows the parent from the collection's
\* ID and keeps the node arm first, the collection's own tuples second.
\*
\* Adding a collection needs `create-collection` on the node (or
\* `patch-collection`, for compatibility). The DID that adds a collection
\* becomes its `owner`, and that owner tuple is written in the same
\* transaction as the collection itself, so a crash cannot leave one without
\* the other. Deleting the collection removes every relation on it in the
\* delete's transaction. A patch can remove the last old version and add a
\* real version under the same ID in that one transaction. Its caller owns
\* the replacement and no old reader follows it. If any old version stays,
\* the owner and every reader stay, even when the patch adds a version too.
\* The node's own identity and an anonymous caller get no owner tuple.
\*
\* The collection's owner, or a node admin (the node's own identity, or a
\* DID holding the node `admin` relation), may grant `reader` to a named DID
\* and revoke it. Nothing else is grantable: only a new lifetime sets `owner`,
\* and `*` is never a target, so no collection relation is held by everyone.
\* A reader grants nothing. Deleting a collection is the owner's, unless a
\* node-wide `patch-collection` allows it.
\*
\* Ownership does not outlive the node's `admin` relation. Revoking `admin`
\* from a DID removes every `owner` relation that DID holds on every
\* collection, in the revoke's transaction, so a collection its creator
\* owned becomes ownerless; the DID keeps a `reader` relation it was granted.
\* Revoking any other node relation leaves ownership alone.
\*
\* A grant or revoke is decided inside the write that stores it: the call
\* reads the granter's authority in the transaction that writes the relation,
\* so a concurrent change that commits first (a revoke of the granter's
\* `admin` relation, which also clears its ownership, say) fails the grant's
\* commit, and the decision runs again on what committed. Two such calls may
\* run at once.
\*
\* `writer`, `manager` and wildcard grants are dropped for now. A `writer`
\* would be one more relation in `ReaderHolds`' place for the document
\* writes and one more grantable name, without changing anything else here.
\*
\* The revoke decides its set of owned collections from a per-subject index
\* range and the store validates that range, so an add by the revoked DID
\* that commits between the revoke's read and its commit aborts the revoke,
\* which then runs again and finds the new owner tuple: whichever commits
\* first, the DID owns nothing after the revoke commits. That is the Commit
\* rule below re-deciding a yes whose version moved (RED NoRevalidate breaks
\* it), so the race needs no transition of its own; RED
\* KeepOwnerOnAdminRevoke breaks the sequential case.
\*
\* The add's own permission is decided the same way. `DecideAdd` reads the
\* node arm and remembers the version; `Add` creates the collection and the
\* owner tuple in the transaction that validates that read, so a yes whose
\* version moved is decided again instead of creating anything (RED
\* NoReaddAdd skips the validation and lets a collection be created past a
\* revoked grant, breaking INV_NoStaleAdd). An add that read
\* a refusal never reaches a commit, so a grant that lands while it runs is
\* not missed: only a revoke can overtake a yes, and the re-decision refuses
\* it. The client sees the permission outcome either way, never a conflict.
\*
\* The model keeps one collection and three of its permissions (patch, read
\* and update) to stay small, and two ordinary DIDs, A and B: one owns the
\* collection and grants the other `reader`. The other collection permissions
\* follow the same two rules (a read is the owner's or a reader's, anything
\* else the owner's) and are listed in the requirements and in
\* NacCollectionScope.lean; a P2P definition merge is out of the model too.
\* Nothing but the owner and a node admin reaches a relation grant: a
\* node-wide `add-nac-relation` holder that is not a node admin gains nothing
\* on a collection.
\*
\* What must never happen:
\*   1. A live collection made by an ordinary DID has an owner tuple naming
\*      anyone else, or none at all; a deleted collection keeps an owner
\*      tuple. (INV_OwnerMatchesCreator)
\*   2. A yes that commits read a state that did not allow it: a change
\*      landed between its read and its commit without aborting it.
\*      (INV_NoStaleYes)
\*   3. A yes that commits was outside the caller's bounds: it was allowed
\*      although the caller is not the owner, is not a reader asking for a
\*      read, and holds nothing node-wide. (INV_CommittedIsBounded)
\*   4. A caller the rules allow is refused. (INV_NoWrongRefusal)
\*   5. A reader, or anyone else but the owner and a node-wide
\*      `patch-collection` holder, deletes the collection.
\*      (INV_DeleteIsOwnersOnly)
\*   6. A grant or revoke lands from someone who is neither the collection's
\*      owner nor a node admin. (INV_GrantsByAuthority)
\*   7. A DID whose node `admin` relation was revoked after it created the
\*      collection still owns it. (INV_AdminRevokeClearsOwner)
\*   8. A relation reaches a permission it does not hold: a reader writes or
\*      patches, an identity with no relation reaches a collection
\*      permission, a reader cannot read, or the owner is refused one.
\*      (INV_Isolation)
\*   9. A grant or revoke lands although, when it commits, its granter no
\*      longer holds the authority it was decided on: a concurrent change
\*      took that authority between the decision and the commit.
\*      (INV_NoStaleGrant)
\*  10. A collection is added by a caller holding neither `create-collection`
\*      nor `patch-collection` on the node. (INV_AddAuthorized)
\*  11. A deleted collection keeps a relation on it, so a collection added
\*      again under the same ID would inherit a stale grant.
\*      (INV_DeleteClearsRelations)
\*  12. A collection relation is stored for `*`, so everyone holds it.
\*      (INV_NoWildcardRelation)
\*  13. An `owner` relation is stored through the relationship call.
\*      (INV_OwnerNeverGranted)
\*  14. A same-ID replacement inherits grants or commits without exactly the
\*      caller's eligible owner tuple. (INV_ReplacementStartsFresh)
\*  15. A patch changes the owner or any reader while an old version survives.
\*      (INV_SiblingKeepsRelations)
\*
\* A node-wide grant working on every collection, and the owner holding every
\* collection permission, are consequences of promise 4.
\*
\* The Rust code this models:
\*   - the policy and its relations   crates/engine/acp/src/nac/policy.rs create_node_policy
\*   - the permissions and their order crates/engine/acp/src/nac/permission.rs NodePermission
\*   - adding a collection            crates/database/db/src/collection/ops/add/mod.rs
\*                                    DB::add_collection, DB::add_collection_with,
\*                                    DB::check_collection_patch, DB::require_add_permission_in_txn,
\*                                    crates/database/db/src/collection/ops/add/if_missing.rs
\*                                    DB::add_collections_prepared, attempt_beside (the
\*                                    permission read is decided in the creating
\*                                    transaction and the attempt re-runs on a lost
\*                                    commit, so a revoke that commits first is decided
\*                                    again and refuses the add),
\*                                    crates/database/db/src/collection/ops/create.rs
\*                                    stage_beside,
\*                                    crates/database/db/src/txn/registry/schemas.rs add_collection
\*   - the owner tuple written        crates/database/db/src/access/nac.rs
\*                                    record_collection_owners_in_txn,
\*                                    crates/database/db/src/nac/trait_impl.rs
\*                                    NacManager::record_collection_owners_in_txn,
\*                                    crates/engine/acp/src/nac/node_acp/operations.rs
\*                                    NodeACP::record_collection_owner
\*   - deleting a collection          crates/database/db/src/collection/ops/delete.rs
\*                                    delete_one_collection (the last version, decided
\*                                    by a validated version scan),
\*                                    crates/database/db/src/collection/ops/version.rs
\*                                    delete_collection_version_with_txn,
\*                                    DeleteVersions::delete_selected_versions (once per
\*                                    collection however many versions a call deletes;
\*                                    retired_ids excludes IDs with surviving versions;
\*                                    replacements keeps only retired IDs also added
\*                                    as non-placeholder versions),
\*                                    crates/database/db/src/definition/patch/mod.rs
\*                                    DB::patch_collection_with_txn, DB::record_replacement_owners
\*                                    (only IDs in replacements),
\*                                    crates/database/db/src/txn/registry/collections.rs
\*                                    DB::delete_collections_in_txn_as,
\*                                    crates/database/db/src/access/nac.rs
\*                                    CollectionTxnAuth::clear_relations_in_txn,
\*                                    crates/engine/acp/src/nac/node_acp/operations.rs
\*                                    NodeACP::clear_collection_relations
\*   - the check                      crates/database/db/src/access/nac.rs DB::check_node_access_as,
\*                                    DB::check_node_access_in_txn, DB::decide_node_permissions_in_txn
\*                                    (the core's one decision for every surface, #3784),
\*                                    and for an add check_any_node_access_as,
\*                                    check_any_node_permission_in_txn,
\*                                    crates/building-blocks/zanzibar/src/engine/mod.rs
\*                                    PermissionEngine::check_any
\*   - the scoped site                crates/engine/query/src/runner/turn.rs QueryRunner::lent
\*   - a relation grant or revoke      crates/database/db/src/access/nac_ops/mod.rs
\*                                    add_nac_actor_relationship_as,
\*                                    delete_nac_actor_relationship_as,
\*                                    add_nac_collection_relationship_as,
\*                                    delete_nac_collection_relationship_as,
\*                                    change_nac_collection_relationship (decided
\*                                    and written inside transact_db_or_end via
\*                                    NacManager::decide_collection_relationship,
\*                                    whose refusal order follows
\*                                    NacManager::decide_relationship in
\*                                    crates/database/db/src/nac/write.rs, and
\*                                    re-decides when the commit loses)
\*   - the admin revoke that clears    crates/engine/acp/src/nac/node_acp/operations.rs
\*     ownership                      NodeACP::remove_admin,
\*                                    crates/engine/acp/src/nac/node_acp/operations.rs
\*                                    NodeACP::clear_collection_ownership (the scan is
\*                                    objects_with_relation_subject, a deciding scan)
\*   - the store scan                 crates/building-blocks/zanzibar/src/store/traits.rs
\*                                    ZanzibarStore::objects_with_relation_subject (the
\*                                    subject-first index it reads is written and removed
\*                                    with each tuple the decide scan covers: a
\*                                    collection `owner` on the node policy, and no other
\*                                    tuple — see zanzibar/store/mod.rs indexed),
\*                                    crates/engine/acp/src/zanzibar/store/transaction.rs
\*                                    TransactionZanzibarStore::objects_with_relation_subject
\*                                    (the validated scan; the persistent store has no
\*                                    caller transaction to validate in and refuses it)
\*   - the union evaluation           crates/building-blocks/zanzibar/src/engine/evaluate.rs
\*                                    PermissionEngine::evaluate_expr_inner (RelationExpression::Union)
\*
\* A batch add or delete is all-or-nothing because every name runs in one
\* transaction: `add_collection` is one transaction per call, and a batch
\* delete is one `delete_collections` transaction; this model's `Add` and
\* `RemoveVersions` are those single transactions, so no separate batch action is
\* modeled. An add decides its permission in that same transaction, so a
\* revoke that lands first aborts it.
EXTENDS Naturals, TLC                      \* numbers and TLC's finite model checking

CONSTANTS                                  \* the knobs each config sets
  Node, A, B, Anon,   \* the identities a request can act as; Node is the node's own
  AnonGrant,          \* the node permissions the wildcard has been granted; every DID holds them
  Bug,                \* "None" for the real code, else the guard a RED config breaks
  MaxVersion          \* how many tuple changes the model allows, so the search stays tiny

NoOwner == "none"              \* the model value meaning "no owner tuple stored"

Perms == {"create-collection", "patch-collection", "read-document", "update-document"}  \* the node permissions the model knows
AdminRelation == "admin"       \* the node relation whose revoke takes ownership with it
Scoped == {"patch-collection", "read-document", "update-document"}  \* what a collection can also hold
ReadScope == {"read-document"} \* the reads a reader holds (get-collection is one more, left out)
Names == {"reader", "owner"}   \* the relation names a call may ask for; only `reader` is grantable
Star == "star"                 \* the wildcard target `*`, which a call may ask for and is refused
Targets == {A, B, Star}        \* whom a call may name as its target
DIDs == {Node, A, B, Anon}     \* every identity that can send a request
Adders == {A, B, Anon, Node}   \* whom the add action may act as, the node's own identity included so its ownerless add is modelled

VARIABLES                                  \* everything the model remembers
  live,          \* TRUE while the one collection the model keeps exists
  creator,       \* the identity that added the live collection (stale while deleted)
  owner,         \* the owner tuple stored on the collection, or NoOwner
  rel,           \* each identity's relations stored on the collection by the call: a subset of Names
  wildcardRel,   \* the relations stored for `*`: everyone would hold these (the real code stores none)
  nodegrant,     \* the node permissions held by A and B (the same as a node tuple)
  phase,         \* a running attempt: "idle", "allow" (decided yes) or "deny"
  asker,         \* who the running attempt acts as
  asked,         \* which permission the running attempt asks for
  seen,          \* the tuple version the running attempt read
  version,       \* a counter bumped by every tuple change, so a read can be revalidated
  badStale,      \* TRUE once a yes commits whose snapshot moved before the commit
  badBounded,    \* TRUE once a yes commits that the real rules do not allow
  badRefused,    \* TRUE once the real rules allow a caller the check refuses
  badDelete,     \* TRUE once someone the rules forbid deletes the collection
  badGrant,      \* TRUE once a grant or revoke lands from someone without the authority
  badAdd,        \* TRUE once an add the rules forbid lands
  adminRevoked,  \* the DIDs whose node `admin` relation was revoked while this collection was theirs
  rphase,        \* the split relationship call's state: "idle" or "decided" (authority read, not yet committed)
  rby,           \* who the split call acts as
  rto,           \* the split call's target
  rrel,          \* the relation the split call grants or revokes
  rkind,         \* "grant" or "revoke"
  rseen,         \* the tuple version the split call's decision read
  badStaleGrant, \* TRUE once a grant or revoke lands that its granter could no longer make
  aphase,        \* the add's attempt: "idle", "mayadd" (decided yes) or "refused" (decided no)
  aas,           \* who the running add acts as
  aseen,         \* the tuple version the add's permission read saw
  badStaleAdd,   \* TRUE once an add commits although its own permission read moved
  badSplitRevoke, \* TRUE once an admin revoke's admin delete landed without its ownership clear
  badReplacement, \* TRUE if a replacement committed with the wrong owner or an old grant
  badSibling      \* TRUE if a patch changed a grant while an old version survived

vars == <<live, creator, owner, rel, wildcardRel, nodegrant, phase, asker, asked, seen, version,  \* the tuple of all state
          badStale, badBounded, badRefused, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke,  \* the flags
          rphase, rby, rto, rrel, rkind, rseen, badStaleGrant,  \* the relationship calls
          aphase, aas, aseen, badStaleAdd,  \* the add's retried attempt
          badReplacement, badSibling>>      \* the two patch outcomes

\* The relationship calls' state, for saying a step leaves it as it is.
relCalls == <<rphase, rby, rto, rrel, rkind, rseen, badStaleGrant>>

\* The add's attempt state, for saying a step leaves it as it is.
addAttempt == <<aphase, aas, aseen, badStaleAdd>>

\* Only a version change checks the patch's committed relations.
patchChecks == <<badReplacement, badSibling>>           \* the two patch verdicts

\* Whether `w` holds node permission `p` through a stored node grant. This is
\* the node arm of the real check. The policy makes every node permission
\* `this + owner + admin` (`create_node_policy`), so the `admin` relation is
\* a stored grant of every permission too.
StoredNodeGrant(w, p) ==                        \* does a stored node tuple grant `p` to `w`?
  /\ w \in {A, B}              \* only A and B have stored grants the model varies
  /\ (p \in nodegrant[w] \/ AdminRelation \in nodegrant[w])  \* a grant of `p`, or the `admin` relation

\* The node arm as the real check evaluates it: the node's own identity always
\* passes, any DID holds a node permission stored for `*` (the wildcard subject
\* `check_permission_direct` accepts for every subject), and any other
\* identity needs a stored node grant of its own.
TrueNodeArm(w, p) ==                      \* the node arm as the real code reads it
  \/ w = Node                 \* the node's own identity is always allowed
  \/ StoredNodeGrant(w, p)                           \* a stored node grant counts
  \/ p \in AnonGrant                                 \* a wildcard grant counts for every DID

\* The node arm with a RED's break in it. RED SkipNodeArm drops the stored
\* grants and the wildcard's grant, as a scoped check that forgot the node arm
\* would.
EffectiveNodeArm(w, p) ==                 \* the node arm as the code under test reads it
  \/ w = Node                 \* the node's own identity is always allowed
  \/ (Bug # "SkipNodeArm"     \* unless the guard is broken,
      /\ (StoredNodeGrant(w, p)                           \* a stored node grant counts,
          \/ p \in AnonGrant))                          \* and a wildcard grant counts for every DID

\* Whether `g` is a node admin: the node's own identity, or a DID holding the
\* node `admin` relation (the policy's `admin` is `this + owner`).
IsNodeAdmin(g) ==                         \* does `g` hold the node `admin` relation?
  \/ g = Node                                         \* the node's own identity is the node owner
  \/ (g \in {A, B} /\ AdminRelation \in nodegrant[g]) \* a DID granted `admin`

\* The relations `w` holds on the collection: its own, plus whatever `*` was
\* granted, which everyone would hold. In the real code `*` never holds one.
RelOf(w) ==                               \* the relations `w` holds on the collection
  (IF w \in {A, B} THEN rel[w] ELSE {}) \cup wildcardRel   \* its own, and the wildcard's

\* Whether `w` holds `r` on the collection.
RelHoldsOn(w, r) ==                       \* does `w` hold relation `r`?
  r \in RelOf(w)                                      \* the relation is in its set

\* The relations that hold a permission, the real rule: the owner everything,
\* a reader the reads and nothing else.
TrueRelHolds(w, p) ==                     \* the collection arm as the real code reads it
  \/ w = owner                                        \* the owner holds every permission
  \/ (p \in ReadScope /\ RelHoldsOn(w, "reader"))     \* a reader holds the reads

\* The permissions a reader holds under the code under test. RED ReaderWrites
\* lets a reader update a document and RED ReaderPatches lets it patch the
\* collection, as a relation table that gave `reader` too much would.
ReaderHolds ==                            \* what `reader` holds
  CASE Bug = "ReaderWrites" -> ReadScope \cup {"update-document"}   \* RED: a reader writes too
    [] Bug = "ReaderPatches" -> ReadScope \cup {"patch-collection"} \* RED: a reader patches too
    [] OTHER -> ReadScope                                          \* the real code: the reads alone

\* The collection arm with a RED's break in it. An `owner` tuple stored by the
\* call (only a RED stores one) holds everything, as the real check reads
\* every owner tuple. RED SkipOwnerArm drops the owner clause, as a scoped
\* check that forgot the owner relation would.
RelHolds(w, p) ==                         \* the collection arm as the code under test reads it
  \/ (Bug # "SkipOwnerArm" /\ (w = owner \/ RelHoldsOn(w, "owner")))  \* the owner holds every permission
  \/ (p \in ReaderHolds /\ RelHoldsOn(w, "reader"))  \* a reader holds what the table gives it

\* A permission is allowed when either arm says so. The code checks the node
\* arm first and stops when it grants; the union gives the same answer, and
\* only the work differs (NacCollectionScope.lean proves the two equal).
Allowed(w, p) ==                          \* a permission is allowed by either arm
  EffectiveNodeArm(w, p) \/ RelHolds(w, p)     \* union: node arm or collection arm

\* The bound every decision must meet: the real node arm or the real collection
\* arm says yes. It never changes with a RED's bug, which is what makes it an
\* independent check on `Allowed`.
Bounded(w, p) ==                          \* the real rules: is this decision allowed?
  TrueNodeArm(w, p) \/ TrueRelHolds(w, p)      \* union: node arm or collection arm

\* Adding a collection: a node grant of `create-collection`, the wildcard's
\* grant, or `patch-collection` on the node (compatibility). There is no
\* collection yet, so only the node arm can answer.
TrueCanAdd(w) ==                          \* may `w` add a collection in the real code?
  TrueNodeArm(w, "create-collection") \/ TrueNodeArm(w, "patch-collection")  \* create, or patch for compat

\* May `w` add a collection. RED AddUnchecked lets anyone add one, as an add
\* that compared nothing would.
CanAdd(w) ==                              \* may `w` add a collection?
  TrueCanAdd(w) \/ Bug = "AddUnchecked"   \* the real rule, or the RED's open door

\* Who may grant or revoke relation `r` for target `s`, the real rule: only
\* `reader`, only to a named DID, and only by the collection's owner or a node
\* admin, which is how an ownerless collection gets a reader.
TrueCanGrant(g, s, r) ==                  \* may `g` change `r` for `s` in the real code?
  /\ r = "reader"                                     \* `reader` is the only grantable relation
  /\ s # Star                                         \* the target is a named DID, never `*`
  /\ (g = owner \/ IsNodeAdmin(g))                    \* the owner or a node admin

\* Who may grant or revoke relation `r` for target `s` under the code under
\* test. RED OwnerGrantable lets the call name `owner`, RED WildcardGrant
\* lets it name `*`, and RED ReaderGrants lets a reader grant, as a check
\* that compared names loosely or read any relation as authority would.
CanGrant(g, s, r) ==                      \* may `g` change `r` for `s`?
  /\ (r = "reader" \/ Bug = "OwnerGrantable")         \* `reader` only, or anything under the RED
  /\ (s # Star \/ Bug = "WildcardGrant")              \* a named DID only, or `*` under the RED
  /\ \/ g = owner                                     \* the owner,
     \/ IsNodeAdmin(g)                                \* a node admin,
     \/ (Bug = "ReaderGrants" /\ RelHoldsOn(g, "reader"))  \* or, under the RED, a reader

\* Who may delete the collection, the real rule: its owner, or a node-wide
\* `patch-collection` holder. A reader cannot.
TrueCanDelete(w) ==                       \* may `w` delete the collection in the real code?
  \/ w = owner                                        \* the owner, on the collection arm
  \/ TrueNodeArm(w, "patch-collection")               \* or a node-wide patch grant

\* Who may delete the collection. RED ReaderDeletes lets a reader delete the
\* owner's collection, wiping its ownership.
CanDelete(w) ==                           \* may `w` delete the collection?
  \/ w = owner                                        \* the owner, on the collection arm
  \/ EffectiveNodeArm(w, "patch-collection")          \* or a node-wide patch grant
  \/ (Bug = "ReaderDeletes" /\ RelHoldsOn(w, "reader"))  \* RED: a reader deletes too

TypeOK ==                                 \* every variable keeps its type
  /\ live \in BOOLEAN                                 \* the collection exists or not
  /\ creator \in DIDs \cup {NoOwner}                  \* who made it, or none once forgotten
  /\ owner \in DIDs \cup {NoOwner}                    \* the stored owner tuple, or none
  /\ rel \in [{A, B} -> SUBSET Names]                 \* each identity's relations
  /\ wildcardRel \in SUBSET Names                     \* the relations stored for `*`
  /\ nodegrant \in [{A, B} -> SUBSET (Perms \cup {AdminRelation})]  \* each identity's node permissions and admin
  /\ phase \in {"idle", "allow", "deny"}              \* the attempt's state
  /\ asker \in DIDs                                   \* who is asking
  /\ asked \in Scoped                                 \* what is being asked
  /\ seen \in 0..MaxVersion                           \* the version the attempt read
  /\ version \in 0..MaxVersion                        \* how many tuple changes happened
  /\ badStale \in BOOLEAN                             \* the stale-yes flag
  /\ badBounded \in BOOLEAN                           \* the out-of-bounds-yes flag
  /\ badRefused \in BOOLEAN                           \* the wrong-refusal flag
  /\ badDelete \in BOOLEAN                            \* the forbidden-delete flag
  /\ badGrant \in BOOLEAN                             \* the forbidden-grant flag
  /\ badAdd \in BOOLEAN                               \* the forbidden-add flag
  /\ adminRevoked \in SUBSET {A, B}                   \* whose admin revoke cleared their ownership
  /\ badSplitRevoke \in BOOLEAN                       \* the split-revoke flag
  /\ rphase \in {"idle", "decided"}                   \* the split call's state
  /\ rby \in {A, B, Node}                             \* who it acts as
  /\ rto \in Targets                                  \* its target
  /\ rrel \in Names                                   \* its relation
  /\ rkind \in {"grant", "revoke"}                    \* its change
  /\ rseen \in 0..MaxVersion                          \* the version it read
  /\ badStaleGrant \in BOOLEAN                        \* the stale-grant flag
  /\ aphase \in {"idle", "mayadd", "refused"}         \* the add's attempt state
  /\ aas \in Adders                                   \* who it acts as
  /\ aseen \in 0..MaxVersion                          \* the version its permission read saw
  /\ badStaleAdd \in BOOLEAN                          \* the stale-add flag
  /\ badReplacement \in BOOLEAN                       \* the wrong replacement flag
  /\ badSibling \in BOOLEAN                           \* the changed sibling flag

Init ==                                   \* the starting state
  /\ live = FALSE                                      \* no collection exists yet
  /\ creator = NoOwner                                 \* nobody made one
  /\ owner = NoOwner                                   \* so there is no owner tuple
  /\ rel = [w \in {A, B} |-> {}]                        \* nobody holds a relation
  /\ wildcardRel = {}                                 \* and `*` holds none
  /\ nodegrant = [w \in {A, B} |-> IF w = A THEN {"create-collection"} ELSE {}]  \* A may add one, as a create grant lets it
  /\ phase = "idle"                                    \* no attempt is running
  /\ asker = A                                         \* a placeholder asker
  /\ asked = "patch-collection"                        \* a placeholder permission
  /\ seen = 0                                          \* no read has happened
  /\ version = 0                                       \* no tuple has changed
  /\ badStale = FALSE                                  \* nothing bad yet
  /\ badBounded = FALSE                                \* nothing bad yet
  /\ badRefused = FALSE                                \* nothing bad yet
  /\ badDelete = FALSE                                 \* nothing bad yet
  /\ badGrant = FALSE                                  \* nothing bad yet
  /\ badAdd = FALSE                                    \* nothing bad yet
  /\ adminRevoked = {}                                 \* no admin was revoked
  /\ badSplitRevoke = FALSE                            \* no split revoke yet
  /\ rphase = "idle"                                   \* no split call is running
  /\ rby = Node                                        \* placeholders
  /\ rto = A                                           \* placeholders
  /\ rrel = "reader"                                   \* placeholders
  /\ rkind = "grant"                                   \* placeholders
  /\ rseen = 0                                         \* placeholders
  /\ badStaleGrant = FALSE                             \* nothing bad yet
  /\ aphase = "idle"                                   \* no add is running
  /\ aas = A                                           \* a placeholder adder
  /\ aseen = 0                                         \* no add read has happened
  /\ badStaleAdd = FALSE                               \* nothing bad yet
  /\ badReplacement = FALSE                            \* no replacement has landed
  /\ badSibling = FALSE                                \* no sibling has lost its grants

\* `w` reads its permission at the current state. The decision remembers the
\* tuple version it read, so a change after the read is noticed at commit. The
\* rules are the real ones, so a refusal of a caller they allow is the bug.
Check(w, p) ==                            \* `w` reads its permission now
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ live                                              \* only a live collection is decided on
  /\ phase = "idle"                                    \* one attempt at a time
  /\ rphase = "idle"                                   \* and no split relationship call in flight
  /\ phase' = IF Allowed(w, p) THEN "allow" ELSE "deny"   \* decide from the two arms
  /\ asker' = w                                        \* remember who asked
  /\ asked' = p                                        \* remember what it asked for
  /\ seen' = version                                   \* remember the version it read
  /\ badRefused' = (badRefused \/ (Bounded(w, p) /\ ~Allowed(w, p)))  \* refused though allowed: the bug
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, nodegrant, version, badStale, badBounded, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke>>  \* a check changes no tuple
  /\ UNCHANGED relCalls                                \* and no relationship call moves

\* A decidable attempt commits. The decision read the tuples in its own
\* transaction, so the commit is validated against the tuple version: a
\* change in between sends the attempt round again. RED NoRevalidate skips
\* that validation and commits the stale decision.
Commit ==                                 \* a yes is committed, after revalidation
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ phase = "allow"                                   \* only a yes commits
  /\ phase' = "idle"                                   \* the attempt ends
  /\ IF version # seen /\ Bug # "NoRevalidate"         \* something changed since the read
     THEN /\ UNCHANGED <<badStale, badBounded, badAdd, adminRevoked, badSplitRevoke>>        \* the attempt is decided again, nothing lands
     ELSE /\ badStale' = (badStale \/ (version # seen))  \* a stale yes landing: the bug
          /\ badBounded' = (badBounded \/ ~Bounded(asker, asked))  \* a yes outside the rules: the bug
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, nodegrant, asker, asked, seen, version, badRefused, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke>>  \* a commit changes no tuple
  /\ UNCHANGED relCalls                                \* and no relationship call moves

\* A refused attempt ends; its caller may ask again.
Refused ==                                \* a no ends the attempt
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ phase = "deny"                                    \* only a no ends here
  /\ phase' = "idle"                                   \* the attempt is over
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, nodegrant, asker, asked, seen, version,  \* a refusal moves nothing
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke>>  \* nothing else moves
  /\ UNCHANGED relCalls                                \* and no relationship call moves

\* `w` adds a collection. The collection and its owner tuple are written in
\* one transition, as they are one transaction. RED OwnerOutsideTxn splits
\* them: the add below commits with no owner, and the later transaction that
\* would write the tuple is not modeled, because the add alone already
\* breaks the promise it would repair. RED NodeOwnsItsCollection hands the
\* node's identity and an anonymous caller the owner tuple the code withholds.
\* An add reads `create-collection` (or `patch-collection`) in the same
\* transaction that creates the collection, and remembers the version it read
\* so a commit whose version moved runs the attempt again. That re-decision is
\* what turns a revoke that committed first into a refusal instead of a
\* collection created past its revoked grant.
DecideAdd(w) ==                           \* `w` reads its add permission now
  /\ UNCHANGED patchChecks                             \* this is not a patch
  /\ ~live                                            \* there is no collection yet
  /\ aphase = "idle"                                   \* one add attempt at a time
  /\ rphase = "idle"                                   \* and no split call in flight
  /\ aphase' = IF CanAdd(w) THEN "mayadd" ELSE "refused"   \* decide from the node arm alone
  /\ aas' = w                                         \* remember who is adding
  /\ aseen' = version                                 \* remember the version it read
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, nodegrant, phase, asker, asked, seen, version,  \* a read changes no tuple
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke>>  \* nothing else moves
  /\ UNCHANGED relCalls                               \* and no relationship call moves
  /\ UNCHANGED <<badStaleAdd>>                        \* and no add verdict lands

\* The add's yes commits, or is decided again. The transaction read the node
\* arm, so the commit is validated against the tuple version: a grant or
\* revoke that committed in between sends the attempt round again, and only
\* the re-decision lands. RED NoReaddAdd skips that and lets the stale yes
\* create the collection. With the re-decision in place an add that found the
\* permission refused never reaches a commit at all, so a grant cannot be
\* missed by it: only a revoke can overtake a yes.
\* The add's no ends the attempt; its caller may ask again.
RefuseAdd ==                              \* a refused add attempt ends
  /\ UNCHANGED patchChecks                             \* this is not a patch
  /\ aphase = "refused"                               \* only a no ends here
  /\ aphase' = "idle"                                 \* the attempt is over
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, nodegrant, phase, asker, asked, seen, version,  \* a refusal moves nothing
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke>>  \* nothing else moves
  /\ UNCHANGED relCalls                               \* and no relationship call moves
  /\ UNCHANGED <<aas, aseen, badStaleAdd>>            \* and no add verdict lands

\* `w` adds a collection and its owner tuple in one transaction, and that
\* transaction validates the permission read `DecideAdd` made: a grant or
\* revoke that committed in between re-decides and re-reads instead of creating
\* anything. RED NoReaddAdd skips both the re-decision and the commit-time read,
\* so a revoke of the sole creation grant lands a collection past it (breaking
\* INV_NoStaleAdd). RED AddUnchecked skips the commit-time read but still
\* re-decides, letting a caller without the permission create one.
Add(w) ==                                 \* `w` adds a collection and its owner tuple
  /\ UNCHANGED patchChecks                             \* this is not a patch
  /\ ~live                                             \* only when no collection exists
  /\ aphase = "mayadd" /\ aas = w                      \* this add's own decision said yes
  /\ version < MaxVersion                              \* keep the model bounded
  /\ aphase' = "idle"                                  \* the attempt ends with this commit
  /\ UNCHANGED <<aas, aseen>>                          \* the attempt keeps what it read
  /\ IF aseen # version /\ Bug # "NoReaddAdd"         \* the read moved before this commit
     THEN /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, version>>  \* decided again: nothing lands
          /\ badStaleAdd' = badStaleAdd               \* and no stale yes
          /\ UNCHANGED <<badAdd, adminRevoked, badSplitRevoke>>       \* and no add verdict lands
     ELSE /\ CanAdd(w) \/ Bug = "NoReaddAdd"          \* the permission still holds here (RED skips it)
          /\ live' = TRUE                            \* the collection appears
          /\ creator' = w                            \* remember who made it
          /\ rel' = [x \in {A, B} |-> {}]              \* a new collection starts ungranted
          /\ wildcardRel' = {}                        \* and `*` holds none on it
          /\ owner' = CASE                        \* who the owner tuple names
               w \in {Node, Anon} /\ Bug # "NodeOwnsItsCollection" -> NoOwner  \* the node and anonymous callers own nothing
               [] Bug = "OwnerOutsideTxn" -> NoOwner  \* RED: the tuple is written later
               [] OTHER -> w                          \* the real code: the creator owns it
          /\ badAdd' = (badAdd \/ ~TrueCanAdd(w))     \* an add the rules refuse: the bug
          /\ badStaleAdd' = (badStaleAdd \/ ~TrueCanAdd(w))  \* a yes landing past its lost grant: the bug
          /\ adminRevoked' = {}                      \* a fresh collection has no revoked admin behind it
          /\ version' = version + 1                   \* a tuple changed
  /\ UNCHANGED <<nodegrant, phase, asker, asked, seen, badStale, badBounded, badRefused,  \* adding moves nothing else
                 badDelete, badGrant, badSplitRevoke>>  \* nothing else moves
  /\ UNCHANGED relCalls                                \* and no relationship call moves

\* One step is the whole delete or patch, never a delete followed by an add.
\* For our one ID, `sibling` says the validated scan found an old version
\* outside the deletion set. `added` says a non-placeholder addition has this
\* ID. An addition is not an old sibling. Both flags false mean a plain delete.
\* The two flags summarize the version sets anew for each committed patch.
RemoveVersions(w, sibling, added) ==                   \* `w` changes versions of this ID
  /\ live                                              \* the old collection exists
  /\ version < MaxVersion                              \* keep the model bounded
  /\ CanDelete(w)                                      \* patch authority on the old collection
  /\ live' = (sibling \/ added)                        \* the ID stays visible in either case
  /\ creator' = IF ~sibling /\ added THEN w ELSE creator  \* only a new lifetime has a new creator
  /\ adminRevoked' = IF sibling THEN adminRevoked ELSE {}  \* revocations belong to the old lifetime
  /\ LET removed == ~sibling \/ Bug = "ClearSibling"  \* retired_ids excludes every ID with an old sibling
         record == (removed \/ Bug = "OwnSibling")    \* replacements includes only retired IDs
                   /\ (added \/ Bug = "OwnUnmatchedRemoval")  \* and only if a real addition has this ID
         clear == removed /\ Bug # "KeepRelationsOnDelete"  \* RED skips the delete's cleanup
                  /\ ~(added /\ Bug = "KeepReplacementReaders")  \* RED skips it only on replacement
     IN /\ owner' = CASE                               \* clear first, then record, in one commit
              record /\ w \in {A, B} /\ Bug # "SplitReplacement" -> w  \* RED defers the new owner
              [] removed /\ Bug # "KeepOwnerOnDelete" -> NoOwner  \* otherwise a removed ID loses its owner
              [] OTHER -> owner                        \* an old sibling keeps its owner
        /\ rel' = IF clear THEN [x \in {A, B} |-> {}] ELSE rel  \* clear every named grant for a retired ID
        /\ wildcardRel' = IF clear THEN {} ELSE wildcardRel  \* clear any wildcard grant too
  /\ badReplacement' = (badReplacement \/              \* check the committed tuples against the patch input
       (~sibling /\ added /\                           \* every old version went, a real version arrived
         (owner' # (IF w \in {Node, Anon} THEN NoOwner ELSE w)  \* the patcher's owner tuple is wrong
          \/ (\E x \in {A, B} : rel'[x] # {}) \/ wildcardRel' # {})))  \* or an old grant followed it
  /\ badSibling' = (badSibling \/ (sibling /\          \* independently of the retired_ids calculation,
       <<owner', rel', wildcardRel'>> # <<owner, rel, wildcardRel>>))  \* no grant may change for a survivor
  /\ badDelete' = (badDelete \/ ~TrueCanDelete(w))     \* a forbidden deletion or patch
  /\ version' = version + 1                            \* one commit invalidates old decisions
  /\ UNCHANGED <<nodegrant, phase, asker, asked, seen,  \* no other decision moves
                 badStale, badBounded, badRefused, badGrant, badAdd, badSplitRevoke>>  \* no other verdict lands
  /\ UNCHANGED <<addAttempt, relCalls>>                \* in-flight calls still have their old reads

\* A relationship call is NacManager::change_relationship_as for a node
\* relation, and for a collection relation DB::change_nac_collection_relationship
\* over DB::transact_db_or_end calling
\* NacManager::decide_collection_relationship through
\* NacManagerApi::change_collection_relationship_in_txn: each decides on a
\* fresh write scope, so the authority check reads the tuples inside the
\* transaction that writes the relation, and a commit whose reads moved loses
\* and is decided again on what committed.
\*
\* The model runs one call split into its decision (DecideRel, which reads
\* the authority and remembers the version it read) and its commit
\* (CommitRel), while every other call runs whole (GrantRel, RevokeRel):
\* another call committing between the split call's decision and commit is
\* the race, and a call whose own decision and commit had nothing in between
\* is one step. RED RelAuthorityOutsideTxn reads the split call's authority
\* outside the write: its commit never notices that the authority moved.

\* Whether target `s` holds relation `r`; `*` holds what was stored for everyone.
RelHeld(s, r) ==                          \* does `s` hold `r`?
  IF s = Star THEN r \in wildcardRel ELSE r \in rel[s]  \* the wildcard's set or the DID's own

\* The stored relations after `k` of `r` for target `s`: a named target gains
\* or loses only `r`; `*` would store or take it for everyone.
WriteRel(s, r, k) ==                      \* the relation is written
  IF s = Star                                          \* the wildcard target (only a RED gets here)
  THEN /\ wildcardRel' = IF k = "grant" THEN wildcardRel \cup {r} ELSE wildcardRel \ {r}  \* everyone gains or loses `r`
       /\ UNCHANGED rel                                \* named relations stay
  ELSE /\ rel' = [rel EXCEPT ![s] = IF k = "grant" THEN @ \cup {r} ELSE @ \ {r}]  \* `s` gains or loses only `r`
       /\ UNCHANGED wildcardRel                        \* the wildcard stays

\* `g` grants or revokes relation `r` for target `s` in one step: decided and
\* committed with nothing in between. A revoke needs the same authority as a
\* grant, and revoking something the target does not hold finds nothing to
\* take, as the node call answers `RecordFound: false`.
ChangeRel(g, s, r, k) ==                  \* `g` changes `r` for `s`, whole
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ live                                              \* only a live collection carries relations
  /\ (k = "revoke" => RelHeld(s, r))                   \* a revoke needs something to take
  /\ CanGrant(g, s, r)                                 \* the authority, read in the write
  /\ version < MaxVersion                              \* keep the model bounded
  /\ WriteRel(s, r, k)                                 \* the relation is written
  /\ badGrant' = (badGrant \/ ~TrueCanGrant(g, s, r))   \* a change the rules refuse: the bug
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<live, creator, owner, nodegrant, phase, asker, asked, seen,  \* a change moved nothing else
                 badStale, badBounded, badRefused, badDelete, badAdd, adminRevoked, badSplitRevoke>>  \* nothing else moves
  /\ UNCHANGED relCalls                                \* and the split call does not move

GrantRel(g, s, r) == ChangeRel(g, s, r, "grant")       \* `g` grants `r` to `s`
RevokeRel(g, s, r) == ChangeRel(g, s, r, "revoke")     \* `g` revokes `r` from `s`

\* The split call decides: `g` reads its authority to change `r` for `s` and
\* remembers the version it read. Nothing is written yet.
DecideRel(g, s, r, k) ==                  \* the split call is decided
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ rphase = "idle"                                   \* none is running
  /\ phase = "idle"                                    \* nor a permission check: neither writes, so their order is no race
  /\ live                                              \* only a live collection carries relations
  /\ (k = "revoke" => RelHeld(s, r))                   \* a revoke needs something to take
  /\ CanGrant(g, s, r)                                 \* the authority, read in the write
  /\ rphase' = "decided"                               \* decided, not yet committed
  /\ rby' = g                                          \* who decided it
  /\ rto' = s                                          \* for whom
  /\ rrel' = r                                         \* which relation
  /\ rkind' = k                                        \* grant or revoke
  /\ rseen' = version                                  \* the version the decision read
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, nodegrant, phase, asker, asked, seen, version,  \* a decision writes nothing
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd, adminRevoked, badStaleGrant, badSplitRevoke>>  \* nothing else moves

\* The split call is over, back to its placeholders.
ResetRel ==                               \* the split call ends
  /\ rphase' = "idle"                                  \* free
  /\ rby' = Node                                       \* placeholder
  /\ rto' = A                                          \* placeholder
  /\ rrel' = "reader"                                  \* placeholder
  /\ rkind' = "grant"                                  \* placeholder
  /\ rseen' = 0                                        \* placeholder

\* Whether the split call's commit loses: a tuple moved since its decision
\* read, and the authority was read inside the write, so the move is seen.
\* Under RED RelAuthorityOutsideTxn the write still reads the collection it
\* writes on, so only a delete is seen; a moved authority is not.
RelLoses ==                               \* does the commit lose?
  IF Bug = "RelAuthorityOutsideTxn"                    \* RED: the authority was read outside
  THEN ~live                                           \* only the collection's delete is seen
  ELSE rseen # version                                 \* the real code: any move is seen

\* The split call commits. When nothing moved since its read, the relation is
\* written. When something moved, the commit loses and the decision runs
\* again on what committed: still allowed, it reads the new version and tries
\* again; refused, or a revoke with nothing left to take, it ends with
\* nothing written. Attempts running out (a conflict the caller hears) is
\* left out: it writes nothing either.
CommitRel ==                              \* the split call commits or decides again
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ rphase = "decided"                                \* only a decided call commits
  /\ IF RelLoses                                       \* the commit loses
     THEN /\ IF live /\ CanGrant(rby, rto, rrel) /\ (rkind = "revoke" => RelHeld(rto, rrel))  \* decided again
             THEN /\ rseen' = version                  \* still allowed: it read the new version
                  /\ UNCHANGED <<rphase, rby, rto, rrel, rkind>>  \* and tries again
             ELSE ResetRel                             \* refused now: nothing is written
          /\ UNCHANGED <<rel, wildcardRel, version, badGrant, badAdd, badStaleGrant>>  \* a lost commit writes nothing
     ELSE /\ version < MaxVersion                      \* keep the model bounded
          /\ WriteRel(rto, rrel, rkind)                \* the relation is written
          /\ badGrant' = (badGrant \/ ~TrueCanGrant(rby, rto, rrel))  \* a change the rules refuse: the bug
          /\ badStaleGrant' = (badStaleGrant \/ ~CanGrant(rby, rto, rrel))  \* a change its granter can no longer make: the bug
          /\ version' = version + 1                    \* a tuple changed
          /\ ResetRel                                  \* the call is over
  /\ UNCHANGED <<live, creator, owner, nodegrant, phase, asker, asked, seen,  \* a relationship commit moves nothing else
                 badStale, badBounded, badRefused, badDelete, badAdd, adminRevoked, badSplitRevoke>>  \* nothing else moves

\* `w` is granted node permission `p`: the node-wide arm.
NodeGrant(w, p) ==                        \* `w` is granted node permission `p`
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ p \notin nodegrant[w]                             \* only a new grant changes the state
  /\ version < MaxVersion                              \* keep the model bounded
  /\ nodegrant' = [nodegrant EXCEPT ![w] = @ \cup {p}]  \* the grant is stored
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, phase, asker, asked, seen,  \* a node grant moved nothing else
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke>>  \* nothing else moves
  /\ UNCHANGED relCalls                                \* and no relationship call moves

\* `w`'s node permission `p` is revoked: the node-wide arm goes away.
NodeRevoke(w, p) ==                       \* `w`'s node permission `p` is revoked
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ p \in nodegrant[w]                                \* only a held grant is revoked
  /\ version < MaxVersion                              \* keep the model bounded
  /\ nodegrant' = [nodegrant EXCEPT ![w] = @ \ {p}]    \* the grant is gone
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<live, creator, owner, rel, wildcardRel, phase, asker, asked, seen,  \* a revoke moved nothing else
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd, adminRevoked, badSplitRevoke>>  \* nothing else moves
  /\ UNCHANGED relCalls                                \* and no relationship call moves

\* `w`'s node `admin` relation is granted or revoked. Revoking it removes
\* every `owner` relation `w` holds on every collection in the same
\* transaction, so the collection it made becomes ownerless; `w` keeps a
\* `reader` relation it was granted. That one step is the whole revoke: the
\* code deletes the admin tuple and clears the ownership it implies through
\* one write scope, so a commit either lands both or neither.
\* RED KeepOwnerOnAdminRevoke leaves the owner in place, as a revoke that
\* forgot the cleanup would; RED SplitAdminRevoke splits the step and shows
\* the admin delete landing alone (INV_RevokeIsAtomic).
AdminChange(w, hold) ==                   \* `w` gains or loses the node `admin` relation
  /\ UNCHANGED <<addAttempt, patchChecks>>              \* neither the add nor the patch verdicts move
  /\ w \in {A, B}                                     \* an ordinary DID holds it
  /\ version < MaxVersion                             \* keep the model bounded
  /\ (IF hold THEN AdminRelation \notin nodegrant[w]   \* a grant names a relation not held,
      ELSE AdminRelation \in nodegrant[w])            \* a revoke one held
  /\ nodegrant' = IF hold                            \* the relation is stored or gone
       THEN [nodegrant EXCEPT ![w] = @ \cup {AdminRelation}]   \* a grant stores it
       ELSE [nodegrant EXCEPT ![w] = @ \ {AdminRelation}]      \* a revoke removes it
  /\ owner' = IF hold \/ owner # w \/ Bug = "KeepOwnerOnAdminRevoke"  \* a grant keeps it, the RED keeps it, and another DID's owner is not touched
       THEN owner                                    \* ownership stays
       ELSE NoOwner                                   \* the code clears the revoked admin's ownership
  /\ adminRevoked' = IF hold THEN adminRevoked ELSE adminRevoked \cup {w}  \* remember whose ownership went
  /\ version' = version + 1                           \* a tuple changed
  /\ badSplitRevoke' = badSplitRevoke                  \* an atomic revoke never splits
  /\ UNCHANGED <<live, creator, rel, wildcardRel, phase, asker, asked, seen,  \* the admin change moved nothing else
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd>>  \* nothing else moves
  /\ UNCHANGED relCalls                                \* and no relationship call moves

\* The revoke split into two separate writes, as the code did before the
\* fix: the admin delete can land without the ownership clear. Only the RED
\* enables it, so the model's real step stays the atomic `AdminChange`.
SplitAdminRevoke(w) ==                    \* RED: the revoke's two writes land apart
  /\ UNCHANGED patchChecks                             \* this is not a patch
  /\ Bug = "SplitAdminRevoke"                        \* only the RED can take this step
  /\ w \in {A, B}                                     \* an ordinary DID holds it
  /\ AdminRelation \in nodegrant[w]                   \* a revoke names a relation held
  /\ version < MaxVersion                             \* keep the model bounded
  /\ nodegrant' = [nodegrant EXCEPT ![w] = @ \ {AdminRelation}]  \* the admin delete lands
  /\ owner' = owner                                    \* and the ownership clear does not
  /\ adminRevoked' = adminRevoked \cup {w}             \* the cleaned ownership is recorded as cleared
  /\ badSplitRevoke' = (badSplitRevoke \/ owner = w)   \* the bug: a grant gone, ownership standing
  /\ version' = version + 1                           \* a tuple changed
  /\ UNCHANGED <<live, creator, rel, wildcardRel, phase, asker, asked, seen,  \* nothing else moves
                 badStale, badBounded, badRefused, badDelete, badGrant, badAdd, badStaleAdd>>  \* no other verdict lands
  /\ UNCHANGED relCalls                                \* and no relationship call moves
  /\ UNCHANGED addAttempt                              \* and no add attempt moves

Next ==                                   \* every step the model may take
  \/ \E w \in DIDs, p \in Scoped : Check(w, p)         \* a request is decided
  \/ Commit                                            \* a yes is committed, or re-decided
  \/ Refused                                           \* a no ends
  \/ \E w \in Adders : DecideAdd(w)                    \* an add reads its permission
  \/ RefuseAdd                                         \* or its no ends
  \/ \E w \in Adders : Add(w)                          \* a collection is added
  \/ \E w \in DIDs : RemoveVersions(w, FALSE, FALSE)   \* delete without a matching addition
  \/ \E w \in DIDs : RemoveVersions(w, FALSE, TRUE)    \* replace all old versions in one patch
  \/ \E w \in DIDs, added \in BOOLEAN : RemoveVersions(w, TRUE, added)  \* an old sibling stays
  \/ \E g \in {A, B, Node}, s \in Targets, r \in Names : GrantRel(g, s, r)  \* a relation is granted, whole
  \/ \E g \in {A, B, Node}, s \in Targets, r \in Names : RevokeRel(g, s, r)  \* a relation is revoked, whole
  \/ \E g \in {A, B, Node}, s \in Targets, r \in Names, k \in {"grant", "revoke"} :
       DecideRel(g, s, r, k)                           \* the split call is decided
  \/ CommitRel                                         \* the split call commits, or is decided again
  \/ \E w \in {A, B}, p \in Perms : NodeGrant(w, p)    \* a node grant is made
  \/ \E w \in {A, B}, p \in Perms : NodeRevoke(w, p)   \* a node grant is revoked
  \/ \E w \in {A, B}, hold \in {TRUE, FALSE} : AdminChange(w, hold)  \* admin is granted or revoked
  \/ \E w \in {A, B} : SplitAdminRevoke(w)             \* or, under its RED, its two writes land apart

Spec == Init /\ [][Next]_vars              \* start once, then keep stepping

\* Promise 1: a live collection made by an ordinary DID is owned by exactly
\* that DID, unless that DID's node `admin` relation was revoked after the
\* add (then it owns nothing); the node's and anonymous callers' collections
\* carry no owner, and a deleted collection keeps none.
INV_OwnerMatchesCreator ==                \* promise 1: the owner is the creator
  /\ (live /\ creator \notin {Node, Anon} /\ creator \notin adminRevoked) => owner = creator  \* an ordinary creator owns it
  /\ (live /\ (creator \in {Node, Anon} \/ creator \in adminRevoked)) => owner = NoOwner  \* the node, anon and a revoked admin own nothing
  /\ ~live => owner = NoOwner                          \* a deleted collection keeps no tuple

\* Promise 2: a yes never commits after a change it did not revalidate against.
INV_NoStaleYes ==                         \* promise 2: no stale yes lands
  ~badStale                                            \* no yes outlives the snapshot it read

\* Promise 2 for the add's own permission: an add only runs on a yes whose
\* read version is still the current one, so a grant or revoke that committed
\* after the read is decided again before any collection is created.
INV_NoStaleAdd ==                         \* promise 2: no collection is created past its grant
  ~badStaleAdd                                         \* no collection lands on authority that was revoked

\* Promise 3: every committed yes was within the caller's bounds: the owner,
\* a reader asking for a read, or a node-wide grant.
INV_CommittedIsBounded ==                 \* promise 3: a committed yes obeys the rules
  ~badBounded                                          \* no yes commits outside the rules

\* Promise 4: a caller the rules allow is never refused, so a node-wide grant
\* always works and the owner always holds every collection permission.
INV_NoWrongRefusal ==                     \* promise 4: no allowed caller is refused
  ~badRefused                                          \* no allowed caller is refused

\* Promise 8, as a standing property of every state: the collection arm grants
\* each relation exactly what it holds. A reader never writes or patches but
\* does read, an identity with no relation has no collection arm, and the
\* owner holds every permission. A table that gave a reader an update breaks
\* this without any decision having to be attempted first.
INV_Isolation ==                          \* promise 8: a relation reaches exactly what it holds
  /\ \A w \in DIDs :
       (w # owner /\ RelOf(w) \subseteq {"reader"}) =>  \* a reader that is not the owner
         (~RelHolds(w, "update-document") /\ ~RelHolds(w, "patch-collection"))  \* never writes or patches
  /\ \A w \in DIDs :
       (w # owner /\ RelHoldsOn(w, "reader")) => RelHolds(w, "read-document")  \* a reader reads
  /\ \A w \in DIDs, p \in Scoped :
       (w # owner /\ RelOf(w) = {}) => ~RelHolds(w, p)  \* no relation, no collection arm
  /\ (owner \in DIDs => \A p \in Scoped : RelHolds(owner, p))  \* the owner holds every permission

\* Promise 5: only the owner, or a node-wide `patch-collection` holder, deletes
\* a collection; a reader never does.
INV_DeleteIsOwnersOnly ==                 \* promise 5: a reader never deletes
  ~badDelete                                           \* no forbidden delete lands

\* Promise 10: a collection is only added by a caller holding
\* `create-collection` or, for compatibility, `patch-collection` on the node.
\* A model that never consulted `CanAdd` breaks this.
INV_AddAuthorized ==                      \* promise 10: no unauthorized add lands
  ~badAdd                                              \* no forbidden add lands

\* Promise 11, as a standing property of every state: a deleted collection
\* keeps no relation, so a collection added again under the same ID starts with
\* none. A delete that forgot the cleanup breaks this in the state it leaves.
INV_DeleteClearsRelations ==              \* promise 11: a deleted collection keeps no relation
  ~live => (rel = [x \in {A, B} |-> {}] /\ wildcardRel = {})  \* no relation outlives the collection

\* Promise 14: a replacement commits with no old grants and only the eligible caller as owner.
INV_ReplacementStartsFresh ==                         \* a fresh lifetime starts in the patch itself
  ~badReplacement                                      \* no wrong owner or inherited reader

\* Promise 15: keeping any old version preserves every collection relation.
INV_SiblingKeepsRelations ==                          \* the old lifetime continues
  ~badSibling                                          \* neither owner nor readers changed

\* Promise 6: only the collection's owner or a node admin grants or revokes
\* `reader`; a reader, or a DID holding nothing, never does.
INV_GrantsByAuthority ==                  \* promise 6: a change comes from the owner or a node admin
  ~badGrant                                            \* no forbidden grant lands

\* Promise 12, as a standing property of every state: no collection relation
\* is stored for `*`, so nobody holds one without being named.
INV_NoWildcardRelation ==                 \* promise 12: `*` holds no collection relation
  wildcardRel = {}                                     \* nothing is stored for everyone

\* Promise 13, as a standing property of every state: the relationship call
\* never stores an `owner` relation; only a new lifetime sets the owner.
INV_OwnerNeverGranted ==                  \* promise 13: `owner` is never granted
  \A s \in {A, B} : "owner" \notin rel[s]              \* no DID was handed `owner` by the call

\* Promise 7: revoking a DID's node `admin` relation removes the ownership it
\* holds over its collection, in the same step, so the collection becomes
\* ownerless and is reached through node-wide grants and the readers a node
\* admin grants.
INV_AdminRevokeClearsOwner ==             \* promise 7: a revoked admin owns nothing
  /\ ~badSplitRevoke                       \* no admin delete landed without its ownership clear
  /\ ~(owner \in adminRevoked)             \* no DID whose admin was revoked still owns
  /\ ((live /\ creator \in adminRevoked) => owner = NoOwner)  \* its collection became ownerless

\* Promise 9: a grant or revoke lands only while its granter still holds the
\* authority it was decided on. A concurrent change that takes that authority
\* (its node `admin` revoke, which also clears its ownership, or the
\* collection's delete) and commits first makes the change's commit lose,
\* and the decision runs again on what committed.
INV_NoStaleGrant ==                       \* promise 9: no grant outlives its authority
  ~badStaleGrant                                       \* no change lands without its authority

====                                      \* end of the module
