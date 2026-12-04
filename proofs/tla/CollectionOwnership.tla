---- MODULE CollectionOwnership ----         \* the model's name
\* The story, in plain words.
\*
\* Node access control (NAC) is on. A collection is its own access-control
\* object, keyed by the collection's stable ID, with four relations:
\* `owner`, `manager`, `writer` and `reader`. The relations nest: a manager
\* holds every permission a writer holds, a writer every permission a reader
\* holds, and the owner holds everything.
\*
\* Who may do what on a collection is the union of two arms. The node arm is
\* the same permission on the node object, so a node-wide grant works on
\* every collection; an anonymous caller acts as the wildcard, which holds
\* only what a config grants it. The collection arm is the relations stored
\* on that collection. The collection's parent is always the node, but no
\* parent tuple is stored: the check knows the parent from the collection's
\* ID and keeps the node arm first, the collection's own tuples second.
\*
\* Adding a collection needs `create-collection` on the node (or
\* `patch-collection`, for compatibility). The DID that adds a collection
\* becomes its `owner`, and that owner tuple is written in the same
\* transaction as the collection itself, so a crash cannot leave one without
\* the other. Deleting the collection removes every relation on it in the
\* delete's transaction; a JSON patch that removes a collection's last version
\* is that same delete. The node's own identity and an anonymous caller get
\* no owner tuple.
\*
\* The owner may grant `reader`, `writer` or `manager`, and may revoke any of
\* those three; a manager may grant or revoke only `reader` or `writer`; the
\* node's own identity (the node owner) may grant or revoke any of the three
\* on any collection, which is how an ownerless collection gets its first
\* relation. Deleting a collection is the owner's alone (a manager may patch
\* but not delete), unless a node-wide `patch-collection` allows it.
\*
\* The model keeps one collection and three of its permissions (patch, read
\* and update) to stay small, and two ordinary DIDs, A and B: one owns the
\* collection and grants the other a relation, and a manager's grant is made
\* to the other DID. The other collection permissions follow the same tiers
\* and are listed in the requirements and in NacCollectionScope.lean; a P2P
\* definition merge is out of the model too. Nothing but the node owner and
\* the relations reaches a relation grant: a node-wide `add-nac-relation`
\* holder that is not the node owner gains nothing on a collection.
\*
\* What must never happen:
\*   1. A live collection made by an ordinary DID has an owner tuple naming
\*      anyone else, or none at all; a deleted collection keeps an owner
\*      tuple. (INV_OwnerMatchesCreator)
\*   2. A yes that commits read a state that did not allow it: a change
\*      landed between its read and its commit without aborting it.
\*      (INV_NoStaleYes)
\*   3. A yes that commits was outside the caller's bounds: it was allowed
\*      although the caller is not the owner, holds no relation that reaches
\*      the permission, and holds nothing node-wide.
\*      (INV_CommittedIsBounded)
\*   4. A caller the rules allow is refused. (INV_NoWrongRefusal)
\*   5. A manager deletes a collection it does not own. (INV_DeleteIsOwnersOnly)
\*   6. A manager grants or revokes a `manager` relation.
\*      (INV_GrantsStayInTier)
\*
\* A node-wide grant working on every collection, and the owner holding every
\* collection permission, are consequences of promise 4.
\*
\* The Rust code this models:
\*   - the policy and its relations   crates/engine/acp/src/nac/policy.rs create_node_policy
\*   - the permissions and their order crates/engine/acp/src/nac/permission.rs NodePermission
\*   - adding a collection            crates/database/db/src/collection/ops/add/mod.rs DB::add_collection,
\*                                    crates/database/db/src/collection/ops/create.rs create_collections_atomic
\*   - deleting a collection          crates/database/db/src/collection/ops/delete.rs DB::delete_collection_as
\*                                    (and DB::delete_collections_as for a batch),
\*                                    crates/surfaces/http/src/handlers/collections.rs
\*                                    delete_collections_by_names,
\*                                    crates/entry-points/cli/src/commands/client/collection/document.rs
\*                                    CollectionDeleteArgs::execute
\*   - the check                      crates/database/db/src/access/nac.rs DB::check_node_access_as,
\*                                    DB::check_node_access_in_txn
\*   - the scoped site                crates/engine/query/src/runner/turn.rs QueryRunner::lent
\*   - a relation grant or revoke      crates/database/db/src/access/nac_ops/mod.rs
\*                                    add_nac_actor_relationship_as,
\*                                    delete_nac_actor_relationship_as, and the
\*                                    collection call to be added beside them,
\*                                    whose order is NacManager::decide_relationship
\*                                    (crates/database/db/src/nac/write.rs)
\*   - the union evaluation           crates/building-blocks/zanzibar/src/engine/evaluate.rs
\*                                    PermissionEngine::evaluate_expr_inner (RelationExpression::Union)
EXTENDS Naturals, TLC                      \* numbers and TLC's finite model checking

CONSTANTS                                  \* the knobs each config sets
  Node, A, B, Anon,   \* the identities a request can act as; Node is the node's own
  AnonGrant,          \* the node permissions the wildcard has been granted
  Bug,                \* "None" for the real code, else the guard a RED config breaks
  MaxVersion          \* how many tuple changes the model allows, so the search stays tiny

NoOwner == "none"              \* the model value meaning "no owner tuple stored"
NoRelation == "none"           \* the model value meaning "no relation stored on the collection"

Perms == {"create-collection", "patch-collection", "read-document", "update-document"}  \* the node permissions the model knows
Scoped == {"patch-collection", "read-document", "update-document"}  \* what a collection can also hold
Relations == {"reader", "writer", "manager"}         \* the three relations a collection may carry (never `owner`)
DIDs == {Node, A, B, Anon}     \* every identity that can send a request

VARIABLES                                  \* everything the model remembers
  live,          \* TRUE while the one collection the model keeps exists
  creator,       \* the identity that added the live collection (stale while deleted)
  owner,         \* the owner tuple stored on the collection, or NoOwner
  rel,           \* each identity's relation on the collection: Relations or NoRelation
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
  badGrant       \* TRUE once a grant or revoke the rules forbid lands

vars == <<live, creator, owner, rel, nodegrant, phase, asker, asked, seen, version,  \* the tuple of all state
          badStale, badBounded, badRefused, badDelete, badGrant>>  \* the rest of the tuple

\* Whether `w` holds node permission `p` through a stored node grant. This is
\* the node arm of the real check.
StoredNodeGrant(w, p) ==                        \* does a stored node tuple grant `p` to `w`?
  /\ w \in {A, B}              \* only A and B have stored grants the model varies
  /\ p \in nodegrant[w]        \* and only when the grant names `p`

\* The node arm as the real check evaluates it: the node's own identity always
\* passes, an anonymous caller holds exactly what the wildcard was granted, and
\* any other identity needs a stored node grant.
TrueNodeArm(w, p) ==                      \* the node arm as the real code reads it
  \/ w = Node                 \* the node's own identity is always allowed
  \/ StoredNodeGrant(w, p)                           \* a stored node grant counts
  \/ (w = Anon /\ p \in AnonGrant)                   \* the wildcard holds what it was granted

\* The node arm with a RED's break in it. RED SkipNodeArm drops the stored
\* grants and the wildcard's grant, as a scoped check that forgot the node arm
\* would.
EffectiveNodeArm(w, p) ==                 \* the node arm as the code under test reads it
  \/ w = Node                 \* the node's own identity is always allowed
  \/ (Bug # "SkipNodeArm"     \* unless the guard is broken,
      /\ (StoredNodeGrant(w, p)                           \* a stored node grant counts,
          \/ (w = Anon /\ p \in AnonGrant)))              \* and the wildcard holds what it was granted

\* The relation `w` holds on the collection; identities other than A and B
\* hold none, which keeps the state small.
RelOf(w) ==                               \* the relation `w` holds on the collection
  IF w \in {A, B} THEN rel[w] ELSE NoRelation   \* others than A and B hold none

\* The relations that hold a permission, the real rule: the owner everything, a
\* manager patch, update and read, a writer update and read, a reader read.
TrueRelHolds(w, p) ==                     \* the collection arm as the real code reads it
  \/ w = owner                                        \* the owner holds every permission
  \/ (p = "read-document" /\ RelOf(w) \in {"reader", "writer", "manager"})  \* any relation reads
  \/ (p = "update-document" /\ RelOf(w) \in {"writer", "manager"})  \* a writer or manager writes docs
  \/ (p = "patch-collection" /\ RelOf(w) = "manager")          \* a manager changes it

\* Who may update a document under the code under test. RED OverGrant lets a
\* reader write, as a relation table that gave a reader too much would.
UpdateHolders ==                          \* the relations that may update a document
  IF Bug = "OverGrant"                    \* unless the guard is broken,
  THEN {"reader", "writer", "manager"}    \* RED: a reader writes too
  ELSE {"writer", "manager"}              \* the real code: a writer or manager writes

\* The collection arm with a RED's break in it. RED SkipOwnerArm drops the owner
\* clause, as a scoped check that forgot the owner relation would.
RelHolds(w, p) ==                         \* the collection arm as the code under test reads it
  \/ (Bug # "SkipOwnerArm" /\ w = owner)                       \* the owner holds every permission
  \/ (p = "read-document" /\ RelOf(w) \in {"reader", "writer", "manager"})  \* any relation reads
  \/ (p = "update-document" /\ RelOf(w) \in UpdateHolders)     \* the update holders write docs
  \/ (p = "patch-collection" /\ RelOf(w) = "manager")          \* a manager changes it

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
CanAdd(w) ==                              \* may `w` add a collection?
  EffectiveNodeArm(w, "create-collection") \/ EffectiveNodeArm(w, "patch-collection")  \* create, or patch for compat


\* Who may grant relation `r`, the real rule: the collection's owner may grant
\* all three, a manager a reader or a writer (never another manager), and the
\* node's own identity any of them, which is how an ownerless collection gets
\* a relation.
TrueCanGrant(g, r) ==                     \* may `g` grant relation `r` in the real code?
  \/ g = owner                                        \* the owner grants anything
  \/ g = Node                                         \* the node owner grants anything
  \/ (RelOf(g) = "manager" /\ r \in {"reader", "writer"})   \* a manager grants reader or writer

\* Who may grant relation `r`. RED ManagerGrantsManager lets a manager grant
\* `manager`, as a check that compared relation names loosely would.
CanGrant(g, r) ==                         \* may `g` grant relation `r`?
  \/ g = owner                                        \* the owner grants anything
  \/ g = Node                                         \* the node owner grants anything
  \/ (RelOf(g) = "manager" /\ (Bug = "ManagerGrantsManager" \/ r \in {"reader", "writer"}))  \* a manager two, or all under the RED

\* Who may revoke `w`'s relation: exactly who may grant it, so a manager may
\* revoke only a reader's or a writer's relation, never another manager's.
CanRevoke(g, w) ==                        \* may `g` revoke `w`'s relation?
  CanGrant(g, rel[w])                     \* the same authority as granting it

\* Who may delete the collection, the real rule: its owner, or a node-wide
\* `patch-collection` holder. A manager of the collection may patch it but not
\* delete it, so a delete cannot wipe the owner's ownership.
TrueCanDelete(w) ==                       \* may `w` delete the collection in the real code?
  \/ w = owner                                        \* the owner alone, on the collection arm
  \/ TrueNodeArm(w, "patch-collection")               \* or a node-wide patch grant

\* Who may delete the collection. RED ManagerDeletes lets a manager delete the
\* owner's collection, wiping its ownership.
CanDelete(w) ==                           \* may `w` delete the collection?
  \/ w = owner                                        \* the owner alone, on the collection arm
  \/ EffectiveNodeArm(w, "patch-collection")          \* or a node-wide patch grant
  \/ (Bug = "ManagerDeletes" /\ RelOf(w) = "manager")  \* RED: a manager deletes too

TypeOK ==                                 \* every variable keeps its type
  /\ live \in BOOLEAN                                 \* the collection exists or not
  /\ creator \in DIDs \cup {NoOwner}                  \* who made it, or none once forgotten
  /\ owner \in DIDs \cup {NoOwner}                    \* the stored owner tuple, or none
  /\ rel \in [{A, B} -> Relations \cup {NoRelation}]   \* each identity's relation
  /\ nodegrant \in [{A, B} -> SUBSET Perms]           \* each identity's node permissions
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

Init ==                                   \* the starting state
  /\ live = FALSE                                      \* no collection exists yet
  /\ creator = NoOwner                                 \* nobody made one
  /\ owner = NoOwner                                   \* so there is no owner tuple
  /\ rel = [w \in {A, B} |-> NoRelation]               \* nobody holds a relation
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

\* `w` reads its permission at the current state. The decision remembers the
\* tuple version it read, so a change after the read is noticed at commit. The
\* rules are the real ones, so a refusal of a caller they allow is the bug.
Check(w, p) ==                            \* `w` reads its permission now
  /\ live                                              \* only a live collection is decided on
  /\ phase = "idle"                                    \* one attempt at a time
  /\ phase' = IF Allowed(w, p) THEN "allow" ELSE "deny"   \* decide from the two arms
  /\ asker' = w                                        \* remember who asked
  /\ asked' = p                                        \* remember what it asked for
  /\ seen' = version                                   \* remember the version it read
  /\ badRefused' = (badRefused \/ (Bounded(w, p) /\ ~Allowed(w, p)))  \* refused though allowed: the bug
  /\ UNCHANGED <<live, creator, owner, rel, nodegrant, version, badStale, badBounded, badDelete, badGrant>>  \* a check changes no tuple

\* A decidable attempt commits. The decision read the tuples in its own
\* transaction, so the commit is validated against the tuple version: a
\* change in between sends the attempt round again. RED NoRevalidate skips
\* that validation and commits the stale decision.
Commit ==                                 \* a yes is committed, after revalidation
  /\ phase = "allow"                                   \* only a yes commits
  /\ phase' = "idle"                                   \* the attempt ends
  /\ IF version # seen /\ Bug # "NoRevalidate"         \* something changed since the read
     THEN /\ UNCHANGED <<badStale, badBounded>>        \* the attempt is decided again, nothing lands
     ELSE /\ badStale' = (badStale \/ (version # seen))  \* a stale yes landing: the bug
          /\ badBounded' = (badBounded \/ ~Bounded(asker, asked))  \* a yes outside the rules: the bug
  /\ UNCHANGED <<live, creator, owner, rel, nodegrant, asker, asked, seen, version, badRefused, badDelete, badGrant>>  \* a commit changes no tuple

\* A refused attempt ends; its caller may ask again.
Refused ==                                \* a no ends the attempt
  /\ phase = "deny"                                    \* only a no ends here
  /\ phase' = "idle"                                   \* the attempt is over
  /\ UNCHANGED <<live, creator, owner, rel, nodegrant, asker, asked, seen, version,  \* a refusal moves nothing
                 badStale, badBounded, badRefused, badDelete, badGrant>>  \* nothing else moves

\* `w` adds a collection. The collection and its owner tuple are written in
\* one transition, as they are one transaction. RED OwnerOutsideTxn splits
\* them: the add below commits with no owner, and the later transaction that
\* would write the tuple is not modeled, because the add alone already
\* breaks the promise it would repair.
Add(w) ==                                 \* `w` adds a collection and its owner tuple
  /\ ~live                                             \* only when no collection exists
  /\ CanAdd(w)                                         \* and `w` holds an add permission
  /\ version < MaxVersion                              \* keep the model bounded
  /\ live' = TRUE                                      \* the collection appears
  /\ creator' = w                                      \* remember who made it
  /\ rel' = [x \in {A, B} |-> NoRelation]              \* a new collection starts ungranted
  /\ owner' = CASE                          \* who the owner tuple names
       w \in {Node, Anon} -> NoOwner                   \* the node and anonymous callers own nothing
       [] Bug = "OwnerOutsideTxn" -> NoOwner           \* RED: the tuple is written later
       [] OTHER -> w                                   \* the real code: the creator owns it
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<nodegrant, phase, asker, asked, seen, badStale, badBounded, badRefused,  \* adding moves nothing else
                 badDelete, badGrant>>                 \* nothing else moves

\* `w` deletes the collection; the delete transaction removes every relation on
\* it. A JSON patch that removes the collection's last version is this same
\* delete, with the same authority. RED KeepOwnerOnDelete leaves the owner
\* behind, so the deleted collection still claims one and a re-added
\* collection would inherit it. RED ManagerDeletes lets a manager delete a
\* collection it does not own.
Delete(w) ==                              \* `w` deletes the collection and its relations
  /\ live                                              \* only a live collection is deleted
  /\ CanDelete(w)                                      \* the owner, or a node-wide patch grant
  /\ version < MaxVersion                              \* keep the model bounded
  /\ live' = FALSE                                     \* the collection is gone
  /\ owner' = IF Bug = "KeepOwnerOnDelete" THEN owner ELSE NoOwner  \* RED keeps it; the code clears it
  /\ rel' = [x \in {A, B} |-> NoRelation]              \* the collection's relations go with it
  /\ badDelete' = (badDelete \/ ~TrueCanDelete(w))     \* a forbidden delete: the bug
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<creator, nodegrant, phase, asker, asked, seen,  \* the delete moved nothing else
                 badStale, badBounded, badRefused, badGrant>>  \* nothing else moves

\* `g` grants relation `r` to `w` on the collection.
GrantRel(g, w, r) ==                      \* `g` grants relation `r` to `w`
  /\ live                                              \* only a live collection is granted on
  /\ CanGrant(g, r)                                    \* the owner and node owner all, a manager two
  /\ version < MaxVersion                              \* keep the model bounded
  /\ rel' = [rel EXCEPT ![w] = r]                      \* `w` now holds `r`
  /\ badGrant' = (badGrant \/ ~TrueCanGrant(g, r))      \* a forbidden grant: the bug
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<live, creator, owner, nodegrant, phase, asker, asked, seen,  \* a grant moved nothing else
                 badStale, badBounded, badRefused, badDelete>>  \* nothing else moves

\* `g` revokes `w`'s relation on the collection, with the authority a grant of
\* that relation needs.
RevokeRel(g, w) ==                        \* `g` revokes `w`'s relation
  /\ live                                              \* only a live collection is revoked on
  /\ rel[w] # NoRelation                               \* `w` holds a relation to revoke
  /\ CanRevoke(g, w)                                   \* the owner and node owner any, a manager reader or writer
  /\ version < MaxVersion                              \* keep the model bounded
  /\ rel' = [rel EXCEPT ![w] = NoRelation]             \* `w` holds nothing now
  /\ badGrant' = (badGrant \/ ~TrueCanGrant(g, rel[w]))  \* a forbidden revoke: the bug
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<live, creator, owner, nodegrant, phase, asker, asked, seen,  \* a revoke moved nothing else
                 badStale, badBounded, badRefused, badDelete>>  \* nothing else moves

\* `w` is granted node permission `p`: the node-wide arm.
NodeGrant(w, p) ==                        \* `w` is granted node permission `p`
  /\ p \notin nodegrant[w]                             \* only a new grant changes the state
  /\ version < MaxVersion                              \* keep the model bounded
  /\ nodegrant' = [nodegrant EXCEPT ![w] = @ \cup {p}]  \* the grant is stored
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<live, creator, owner, rel, phase, asker, asked, seen,  \* a node grant moved nothing else
                 badStale, badBounded, badRefused, badDelete, badGrant>>  \* nothing else moves

\* `w`'s node permission `p` is revoked: the node-wide arm goes away.
NodeRevoke(w, p) ==                       \* `w`'s node permission `p` is revoked
  /\ p \in nodegrant[w]                                \* only a held grant is revoked
  /\ version < MaxVersion                              \* keep the model bounded
  /\ nodegrant' = [nodegrant EXCEPT ![w] = @ \ {p}]    \* the grant is gone
  /\ version' = version + 1                            \* a tuple changed
  /\ UNCHANGED <<live, creator, owner, rel, phase, asker, asked, seen,  \* a revoke moved nothing else
                 badStale, badBounded, badRefused, badDelete, badGrant>>  \* nothing else moves

Next ==                                   \* every step the model may take
  \/ \E w \in DIDs, p \in Scoped : Check(w, p)         \* a request is decided
  \/ Commit                                            \* a yes is committed, or re-decided
  \/ Refused                                           \* a no ends
  \/ \E w \in DIDs : Add(w)                            \* a collection is added
  \/ \E w \in DIDs : Delete(w)                         \* a collection is deleted
  \/ \E g \in {A, B, Node}, w \in {A, B}, r \in Relations : GrantRel(g, w, r)  \* a relation is granted
  \/ \E g \in {A, B, Node}, w \in {A, B} : RevokeRel(g, w)  \* a relation is revoked
  \/ \E w \in {A, B}, p \in Perms : NodeGrant(w, p)    \* a node grant is made
  \/ \E w \in {A, B}, p \in Perms : NodeRevoke(w, p)   \* a node grant is revoked

Spec == Init /\ [][Next]_vars              \* start once, then keep stepping

\* Promise 1: a live collection made by an ordinary DID is owned by exactly
\* that DID, the node's and anonymous callers' collections carry no owner, and
\* a deleted collection keeps none.
INV_OwnerMatchesCreator ==                \* promise 1: the owner is the creator
  /\ (live /\ creator \notin {Node, Anon}) => owner = creator  \* an ordinary creator owns it
  /\ (live /\ creator \in {Node, Anon}) => owner = NoOwner     \* the node and anon own nothing
  /\ ~live => owner = NoOwner                          \* a deleted collection keeps no tuple

\* Promise 2: a yes never commits after a change it did not revalidate against.
INV_NoStaleYes ==                         \* promise 2: no stale yes lands
  ~badStale                                            \* no yes outlives the snapshot it read

\* Promise 3: every committed yes was within the caller's bounds: the owner,
\* a relation that reaches the permission, or a node-wide grant.
INV_CommittedIsBounded ==                 \* promise 3: a committed yes obeys the tiers
  ~badBounded                                          \* no yes commits outside the rules

\* Promise 4: a caller the rules allow is never refused, so a node-wide grant
\* always works and the owner always holds every collection permission.
INV_NoWrongRefusal ==                     \* promise 4: no allowed caller is refused
  ~badRefused                                          \* no allowed caller is refused

\* Promise 5: only the owner, or a node-wide `patch-collection` holder, deletes
\* a collection; a manager patches it but never deletes it.
INV_DeleteIsOwnersOnly ==                 \* promise 5: a manager never deletes
  ~badDelete                                           \* no forbidden delete lands

\* Promise 6: only the collection's owner, the node owner, or a manager below
\* its own tier grants or revokes a relation; a manager never grants or
\* revokes `manager`. `owner` is never a relation here, so naming it is refused
\* before this rule; NacCollectionScope.lean proves that refusal.
INV_GrantsStayInTier ==                   \* promise 6: a grant stays below the granter
  ~badGrant                                            \* no forbidden grant lands

====                                      \* end of the module
