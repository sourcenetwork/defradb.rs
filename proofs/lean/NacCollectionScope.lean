/-! # A collection is scoped to its creator in node access control

The story, in plain words. With node access control (NAC) on, a collection is
its own object with two relations: `owner` and `reader`. Every decision on a
collection asks two things and takes yes from either: the node arm (the same
permission on the node object, so a node-wide grant works on every
collection) and the collection arm (the relations stored on that
collection). The collection's parent is always the node, and it is implicit:
no parent tuple is stored, the check knows the parent from the collection's
ID and reads the node arm first.

The relations are fixed. The owner holds every collection permission: the
reads, the document writes, the schema operations and deleting the
collection. A reader holds the reads alone: `get-collection` and
`read-document`. Everything else on the collection (adding, updating and
deleting documents, patching, truncating, every index and encrypted-index
operation, listing included, and setting a migration) is the owner's, or
the same permission's on the node. Deleting the collection asks the node's
`patch-collection` for its node arm.

Who may grant or revoke a relation is fixed too: the collection's owner or a
node admin may grant or revoke `reader`, to a named DID only. `owner` is
set only when a collection lifetime starts and is never granted, `*` is
never a target, and a reader or a DID holding nothing grants nothing.
CollectionOwnership.tla checks that a patch replacing every old version
starts a new lifetime in one commit (`INV_ReplacementStartsFresh`) and
that any surviving old version keeps all relations (`INV_SiblingKeepsRelations`).
Ownership does not outlive the node's `admin` relation:
revoking `admin` from a DID clears the `owner`
relation it holds on every collection in the same transaction, which is a
node-tuple rule and lives in CollectionOwnership.tla
(`INV_AdminRevokeClearsOwner`), not in the table this file proves.

`writer` and `manager` are dropped for now. A `writer` would be one more
`Relation` whose row in `relGrants` adds the document writes, and one more
row in `mayGrant`; nothing else here would change.

What this file proves:

1. A node-wide grant is a grant on every collection (`node_grant_works`).
2. The owner of a collection holds every collection permission
   (`owner_holds_every`).
3. A reader holds exactly the reads, `get-collection` and `read-document`,
   and nothing else (`reader_holds_only_reads`): it cannot write a
   document, patch, index, migrate, truncate or delete the collection
   (`reader_cannot_*`).
4. With no node grant and no relation on a collection, an identity holds
   nothing on it (`nothing_without_grant_or_relation`).
5. Reading the node arm first and then the collection's relations gives the
   same answer as their unordered union, so the order only affects cost
   (`order_only_affects_cost`).
6. The fixed-target parent arrow (parent is constantly the node) is the same
   as the engine's stored-parent `TupleToUserset` with exactly one parent
   tuple to the node (`one_parent_tuple_arrow`), and with no parent tuple it
   grants only the collection arm (`no_parent_tuple_grants_only_relations`),
   so dropping the stored tuple for the fixed arrow is sound.
7. The collection relationship call hands out exactly the authority the
   requirements give it: the collection's owner or a node admin may grant or
   revoke `reader` to a named DID, and nothing else is allowed to anyone
   (`may_grant_iff`): `owner` is never grantable
   (`nobody_grants_the_owner`), `*` is never a target
   (`nobody_targets_the_wildcard`), and a reader or a stranger grants nothing
   (`readers_and_strangers_grant_nothing`).
8. Deleting the collection asks the node for `patch-collection`, not a
   permission of its own (`delete_asks_the_nodes_patch_permission`).
9. A collection whose stored definition cannot be read tells only its owner
   and a node admin so: they hear the read error
   (`owner_and_admin_hear_the_read_error`), while a reader or a stranger
   hears exactly what a missing collection answers
   (`outsiders_cannot_tell_unreadable_from_missing`), the owner of a missing
   collection is refused as before (`the_owner_of_a_missing_collection_is_refused`),
   an owner the indexes cannot name is not told (`an_unnamed_owner_is_not_told`),
   an unreadable collection is never changed (`unreadable_never_allows`), and
   a readable one answers as `mayGrant` (`answer_found_is_may_grant`). The RED
   cases: surfacing the read error to every caller lets a stranger tell the
   two apart (`leaky_lets_a_stranger_tell`), recognising the owner from
   the definition leaves the owner of an unreadable collection only the
   stranger's refusal (`owner_from_definition_is_not_told`), writing on the
   ID the indexes give lets an unreadable collection be changed
   (`writing_on_the_index_id_changes_an_unreadable_collection`), and picking one
   of two collections claiming the version tells a rival claimant's owner
   (`picking_a_claimant_lets_a_stranger_tell`).
10. The owner of an unreadable collection is the owner of the collection the
   version index scan names, and the scan is modelled as the code runs it
   (`nameOf`): a placeholder's orphan entry changes nothing
   (`orphan_entries_are_skipped`), the collection's own entry names it
   (`the_own_entry_names_the_collection`), the scan never names a rival
   (`the_scan_never_names_a_rival`), so a rival's owner is never recognised
   (`a_rival_owner_is_not_recognised`), and a second claimant or a damaged
   entry names none (`a_rival_claimant_names_none`,
   `a_damaged_claimant_names_none`), which is where `unreadableUnnamed` comes
   from (`a_rival_or_damaged_claimant_leaves_the_owner_unnamed`). The RED
   cases: naming the first claimant recognises a rival's owner
   (`picking_a_claimant_lets_a_stranger_tell`), and skipping a damaged entry
   names a version the index cannot vouch for
   (`skipping_a_damaged_claimant_names_the_version`).

Rust owner: `crates/engine/acp/src/nac/policy.rs` `create_node_policy` (the
node policy and its `owner`/`admin`/permission relations), the collection
policy to be added beside it; `crates/engine/acp/src/nac/permission.rs`
`NodePermission`; `crates/database/db/src/access/nac.rs`
`DB::check_node_access_as` and `DB::check_node_access_in_txn` (the check and
its order); `crates/building-blocks/zanzibar/src/engine/evaluate.rs`
`PermissionEngine::evaluate_expr_inner` (`RelationExpression::Union` and
`RelationExpression::TupleToUserset`). `mayGrant` models the collection
relationship call (`crates/database/db/src/access/nac_ops/mod.rs`
`add_nac_collection_relationship_as`, `delete_nac_collection_relationship_as`,
`crates/database/db/src/nac/write.rs`
`NacManager::decide_collection_relationship` for the decision and
`crates/engine/acp/src/nac/node_acp/operations.rs`
`NodeACP::store_collection_reader_in_write` / `delete_collection_reader_in_write`
for the write), whose refusal order follows `NacManager::decide_relationship`.
The target check is `collection_target` in `crates/database/db/src/nac/write.rs`,
which refuses `*` and a `did:key:` whose key portion is empty or only
whitespace. `answer` models the same call's answer when it looks the
collection up: `crates/database/db/src/access/nac_ops/mod.rs`
`change_nac_collection_relationship_with_txn` builds the lookup, with
`crates/database/db/src/txn/mod.rs` `DbTxn::collection_id_from_indexes`
giving an unreadable collection's ID without its definition, and
`NacManager::decide_collection_relationship` decides on it. Autocommit and an
explicit transaction run the same decision, so the model has no transaction
dimension.

The code this table describes lands in phase 2, with its
`acp::nac::collection_scope::*` tests; this file fixes the table it must meet.
-/

-- The model lives in its own namespace so its names never clash.
namespace NacCollectionScope  -- the model namespace

-- The collection-scoped permissions, each with its Rust wire name beside it.
inductive Perm where  -- the permission type
  -- `get-collection`: may look the collection up.
  | getCollection  -- the get-collection permission
  -- `read-document`: may read the collection's documents.
  | readDocument  -- the read-document permission
  -- `list-index`: may list the collection's indexes.
  | listIndex  -- the list-index permission
  -- `list-encrypted-index`: may list the collection's encrypted indexes.
  | listEncryptedIndex  -- the list-encrypted-index permission
  -- `update-document`: may add or change the collection's documents.
  | updateDocument  -- the update-document permission
  -- `delete-document`: may delete the collection's documents.
  | deleteDocument  -- the delete-document permission
  -- `patch-collection`: may change the collection's definition.
  | patchCollection  -- the patch permission
  -- `new-index`: may add an index to the collection.
  | newIndex  -- the new-index permission
  -- `delete-index`: may remove one of the collection's indexes.
  | deleteIndex  -- the delete-index permission
  -- `new-encrypted-index`: may add an encrypted index.
  | newEncryptedIndex  -- the encrypted-index-add permission
  -- `delete-encrypted-index`: may remove an encrypted index.
  | deleteEncryptedIndex  -- the encrypted-index-delete permission
  -- `set-migration`: may set the collection's lens migration.
  | setMigration  -- the set-migration permission
  -- `truncate-collection`: may remove every document, keeping the schema.
  | truncateCollection  -- the truncate permission
  -- Deleting the collection itself, which only the owner may do.
  | deleteCollection  -- the owner-only delete
  -- Two equal permissions are the same permission.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- The two relations a collection object carries.
inductive Relation where  -- the relation type
  -- `owner`: the DID that created the collection.
  | rOwner  -- the owner relation
  -- `reader`: may read the collection's documents and look it up.
  | rReader  -- the reader relation
  -- Two equal relations are the same relation.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- The reads: the permissions a reader holds.
def isRead : Perm → Bool  -- is this permission a read?
  -- Looking the collection up is a read.
  | .getCollection => true  -- get-collection is a read
  -- Reading its documents is a read.
  | .readDocument => true  -- read-document is a read
  -- Nothing else is: index listings are the owner's, with the schema.
  | _ => false  -- every other permission is the owner's

-- Whether holding relation `r` grants permission `p` on that collection.
def relGrants : Relation → Perm → Bool  -- what a relation grants
  -- The owner grants every collection permission, the delete included.
  | .rOwner, _ => true  -- the owner grants everything
  -- A reader grants the reads and nothing else.
  | .rReader, p => isRead p  -- a reader grants the reads

-- A reader holds exactly the reads: `get-collection` and `read-document`,
-- and no other permission.
theorem reader_holds_only_reads (p : Perm) :  -- theorem: a reader holds the reads alone
    -- A reader's grant of `p`...
    (relGrants .rReader p = true ↔  -- a reader grants `p`
    -- ...means `p` is one of the two reads.
    (p = .getCollection ∨ p = .readDocument)) := by  -- exactly the two reads
  -- Every permission is one of finitely many; the table settles each.
  cases p <;> simp [relGrants, isRead]  -- check each permission

-- A reader reads but does not add or change a document.
theorem reader_cannot_update_a_document : relGrants .rReader .updateDocument = false := by  -- a reader may not update
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader reads but does not delete a document.
theorem reader_cannot_delete_a_document : relGrants .rReader .deleteDocument = false := by  -- a reader may not delete
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader reads the collection but does not change it.
theorem reader_cannot_patch_the_collection : relGrants .rReader .patchCollection = false := by  -- a reader may not patch
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader does not list the collection's indexes: that is the owner's,
-- with the rest of the schema.
theorem reader_cannot_list_an_index : relGrants .rReader .listIndex = false := by  -- a reader may not list an index
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader does not add an index.
theorem reader_cannot_add_an_index : relGrants .rReader .newIndex = false := by  -- a reader may not add an index
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader does not add an encrypted index.
theorem reader_cannot_add_an_encrypted_index : relGrants .rReader .newEncryptedIndex = false := by  -- a reader may not add an encrypted index
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader does not set the collection's migration.
theorem reader_cannot_set_a_migration : relGrants .rReader .setMigration = false := by  -- a reader may not set a migration
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader does not truncate the collection.
theorem reader_cannot_truncate_the_collection : relGrants .rReader .truncateCollection = false := by  -- a reader may not truncate
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader does not delete the collection.
theorem reader_cannot_delete_the_collection : relGrants .rReader .deleteCollection = false := by  -- a reader may not delete the collection
  -- The table answers at once.
  decide  -- the table refuses it

-- The owner deletes the collection, which the table records.
theorem owner_deletes_the_collection : relGrants .rOwner .deleteCollection = true := by  -- the owner may delete it
  -- The table answers at once.
  decide  -- the table allows it

-- Who asks to grant or revoke a relation on a collection.
inductive Granter where  -- who may change a relation
  -- A node admin: the node's own identity, or a DID holding the node `admin`
  -- relation.
  | gNodeAdmin  -- a node admin
  -- The collection's owner.
  | gOwner  -- the collection's owner
  -- A reader of the collection.
  | gReader  -- a reader
  -- A DID holding no relation on the collection and no node `admin`.
  | gStranger  -- anyone else
  -- Two equal granters are the same granter.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- Whom a grant or revoke names.
inductive Target where  -- the call's target
  -- One named DID.
  | tDid  -- a named DID
  -- The wildcard `*`, everyone at once.
  | tWildcard  -- the wildcard
  -- Two equal targets are the same target.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- Who may grant or revoke relation `r` for target `t` on a collection: the
-- collection's owner or a node admin, `reader` only, to a named DID only. A
-- revoke takes exactly the authority a grant of the same relation takes.
def mayGrant : Granter → Relation → Target → Bool  -- who may change relation `r`
  -- A node admin may grant `reader` to a named DID.
  | .gNodeAdmin, .rReader, .tDid => true  -- a node admin grants a reader
  -- The collection's owner may grant `reader` to a named DID.
  | .gOwner, .rReader, .tDid => true  -- the owner grants a reader
  -- Nothing else: no `owner`, no `*`, and no reader or stranger granting.
  | _, _, _ => false  -- nothing else is allowed

-- The call's authority, in one statement: allowed exactly for the owner or a
-- node admin, naming `reader`, for a named DID.
theorem may_grant_iff (g : Granter) (r : Relation) (t : Target) :  -- theorem: the whole rule
    -- The call allows the change...
    (mayGrant g r t = true ↔  -- the call says yes
    -- ...exactly for these granters, this relation and this target.
    ((g = .gOwner ∨ g = .gNodeAdmin) ∧ r = .rReader ∧ t = .tDid)) := by  -- the owner or an admin, reader, a DID
  -- Every granter, relation and target is one of finitely many.
  cases g <;> cases r <;> cases t <;> simp [mayGrant]  -- check each combination

-- The `owner` relation is never granted nor revoked, by anyone, to anyone.
theorem nobody_grants_the_owner (g : Granter) (t : Target) :  -- theorem: owner is never granted
    -- Every granter refuses the `owner` relation.
    mayGrant g .rOwner t = false := by  -- owner is never granted
  -- Every granter and target falls through for `owner`.
  cases g <;> cases t <;> rfl  -- the table refuses each

-- The wildcard `*` is never a target, whoever asks and whatever relation.
theorem nobody_targets_the_wildcard (g : Granter) (r : Relation) :  -- theorem: `*` is never a target
    -- Every granter refuses the wildcard target.
    mayGrant g r .tWildcard = false := by  -- `*` is refused
  -- Every granter and relation falls through for `*`.
  cases g <;> cases r <;> rfl  -- the table refuses each

-- A reader, or a DID holding nothing, changes no relation at all.
theorem readers_and_strangers_grant_nothing (r : Relation) (t : Target) :  -- theorem: no authority without owner or admin
    -- A reader changes nothing.
    mayGrant .gReader r t = false ∧  -- a reader is refused
    -- A stranger changes nothing either.
    mayGrant .gStranger r t = false := by  -- a stranger is refused
  -- Both rows fall through for every relation and target.
  cases r <;> cases t <;> exact ⟨rfl, rfl⟩  -- the table refuses each

-- The collection's owner and a node admin both grant a reader to a DID, which
-- is how an ownerless collection gets its first reader.
theorem owner_and_admin_grant_a_reader :  -- theorem: the two authorities grant a reader
    -- The owner may.
    mayGrant .gOwner .rReader .tDid = true ∧  -- the owner grants a reader
    -- And a node admin may.
    mayGrant .gNodeAdmin .rReader .tDid = true := by  -- an admin grants a reader
  -- Both rows of the table say yes.
  decide  -- the table allows both

-- The node arm's answers: one bool per permission.
abbrev Grant := Perm → Bool  -- one node-arm answer per permission

-- The relations one identity holds on one collection, as the store keeps them.
abbrev Relations := List Relation  -- the relations one identity holds

-- The collection arm: does any relation this identity holds grant `p`?
def anyGrant : Relations → Perm → Bool  -- the collection arm, as a walk
  -- No relation stored: nothing is granted.
  | [], _ => false  -- no relation, no grant
  -- One relation stored: it grants `p`, or the rest do.
  | r :: rs, p => relGrants r p || anyGrant rs p  -- the head grants, or the tail does

-- The node permission a collection permission is checked as on the node
-- object. One entry differs from the permission's own name: deleting the
-- collection is checked as `patch-collection` on the node, so a node-wide
-- `patch-collection` holder may delete one.
def nodeAsks : Perm → Perm  -- the node permission a collection permission asks
  -- Deleting the collection asks `patch-collection` on the node.
  | .deleteCollection => .patchCollection  -- a node-wide patch grant deletes
  -- Every other permission asks for itself.
  | p => p  -- the permission's own name

-- The node arm's answer for collection permission `p`: the mapped node
-- permission's answer.
def nodeCheck (node : Grant) (p : Perm) : Bool :=  -- the node arm, through the mapping
  -- Ask the node for the mapped permission.
  node (nodeAsks p)  -- the mapped node permission's answer

-- Deleting a collection is checked as `patch-collection` on the node.
theorem delete_asks_the_nodes_patch_permission :
    nodeAsks .deleteCollection = .patchCollection := by  -- the mapping, for the delete
  -- The mapping's first row.
  decide  -- the table says so

-- The check as the code runs it: the node arm first, then the relations.
def checkOrdered (node : Grant) (rels : Relations) (p : Perm) : Bool :=  -- the ordered check
  -- A node-wide grant answers at once; otherwise the collection decides.
  if nodeCheck node p then true else anyGrant rels p  -- node arm first, then the relations

-- The same two arms as one unordered union, which the set expression says.
def checkUnion (node : Grant) (rels : Relations) (p : Perm) : Bool :=  -- the unordered union
  -- Either arm saying yes is a yes.
  nodeCheck node p || anyGrant rels p  -- either arm says yes

-- The parent a collection's fixed-target arrow names, always the node object.
def fixedParent : String :=  -- the fixed parent
  -- The node object's ID: the parent is constantly the node.
  "node"  -- it is the node object

-- Ask the permission at each stored parent object, as the engine's
-- `TupleToUserset` does for `tuple_relation = "parent"`.
def anyParent (nodeAt : String → Grant) (parents : List String) (p : Perm) : Bool :=  -- the stored-parent walk
  -- Walk the stored parent tuples.
  match parents with  -- look at the stored parents
  -- No parent tuple: the arrow grants nothing through a parent.
  | [] => false  -- no tuple, nothing granted
  -- One parent tuple: ask it, or the remaining parents.
  | parent :: rest => nodeAt parent p || anyParent nodeAt rest p  -- ask this parent, or the rest

-- The engine's stored-parent `TupleToUserset`, unioned with the collection arm.
-- Each parent is asked for the permission `p` maps to, exactly as the fixed
-- arrow asks the node object, so both shapes agree on every permission.
def tupleToUserset (nodeAt : String → Grant) (parents : List String)  -- the engine shape: parents unioned with the relations
    (rels : Relations) (p : Perm) : Bool :=  -- it returns a bool
  -- Either a parent object grants the mapped permission, or the collection's own relations do.
  anyParent (fun parent => nodeCheck (nodeAt parent)) parents p || anyGrant rels p  -- a parent grants, or the relations do

-- A node-wide grant is a grant on every collection, whatever relations the
-- collection carries and whatever permission is asked for.
theorem node_grant_works (node : Grant) (rels : Relations) (p : Perm)  -- theorem: a node grant works everywhere
    -- The node arm says yes for this permission.
    (h : nodeCheck node p = true) :  -- assume the node arm says yes
    -- So the collection check says yes, for every collection.
    checkOrdered node rels p = true := by  -- the check says yes
  -- Open the check and use that the node arm answered yes.
  simp [checkOrdered, h]  -- unfold and use the assumption

-- With no node grant and no relation on a collection, an identity holds
-- nothing on it: every permission is refused.
theorem nothing_without_grant_or_relation (node : Grant)  -- theorem: nothing without a grant or a relation
    -- The identity holds no node permission at all.
    (hn : ∀ q, node q = false) (p : Perm) :  -- assume no node permission
    -- So the collection check refuses, with no relation on the collection.
    checkOrdered node [] p = false := by  -- the check refuses
  -- The node arm refuses the mapped permission, and the empty relation list
  -- grants nothing.
  simp [checkOrdered, nodeCheck, anyGrant, hn]  -- the node refuses and no relation grants

-- Holding a relation grants `p` exactly when some stored relation does.
theorem anyGrant_eq_true_iff (rels : Relations) (p : Perm) :  -- lemma: the arm says yes iff a relation grants it
    -- The collection arm says yes...
    (anyGrant rels p = true ↔  -- forward: the arm says yes
    -- ...exactly when one of the stored relations grants `p`.
    ∃ r ∈ rels, relGrants r p = true) := by  -- it means some relation grants it
  -- One relation at a time, along the list.
  induction rels with  -- induct along the list
  -- The empty list grants nothing, and holds no relation.
  | nil => simp [anyGrant]  -- empty list: no grant
  -- One more relation: it grants `p`, or the rest do.
  | cons r rs ih =>  -- head and tail
    -- Unfold the arm to reach the head and the tail.
    simp only [anyGrant]  -- unfold the arm
    -- A yes is either the head's or the tail's.
    rw [Bool.or_eq_true, ih]  -- a yes is the head or the tail
    -- Close both directions of the equivalence.
    constructor  -- prove both directions
    -- A yes from the head, or from a relation in the tail.
    · rintro (hr | ⟨s, hs, hg⟩)  -- a yes means a member grants it
      -- The head is in the list and grants it.
      · exact ⟨r, List.mem_cons_self _ _, hr⟩  -- the head itself
      -- The tail's witness is in the list too.
      · exact ⟨s, List.mem_cons_of_mem _ hs, hg⟩  -- a member of the tail
    -- A relation in the list is the head or lies in the tail.
    · rintro ⟨s, hs, hg⟩  -- a member is the head or in the tail
      -- Split the membership on the head.
      rcases List.mem_cons.mp hs with h | h  -- split the membership
      -- The head itself grants `p`.
      · exact Or.inl (h ▸ hg)  -- the head grants it
      -- The tail grants `p`.
      · exact Or.inr ⟨s, h, hg⟩  -- the tail grants it

-- The owner of a collection holds every collection permission on it.
theorem owner_holds_every (node : Grant) (rels : Relations) (p : Perm)  -- theorem: the owner holds everything
    -- The owner relation is stored on the collection.
    (h : Relation.rOwner ∈ rels) :  -- assume the owner relation is stored
    -- Then every collection permission is granted.
    checkOrdered node rels p = true := by  -- then the check says yes
  -- The owner relation alone grants `p`.
  have hany : anyGrant rels p = true :=  -- the owner relation grants it
    (anyGrant_eq_true_iff rels p).mpr ⟨.rOwner, h, rfl⟩  -- by the lemma
  -- Split on whether the node arm also says yes.
  by_cases hn : nodeCheck node p = true  -- split on the node arm
  -- The node arm answers yes: the check stops there.
  · simp [checkOrdered, hn]  -- the node arm says yes
  -- The node arm refuses: the owner grants it anyway.
  · have hf : nodeCheck node p = false := by simpa using hn  -- the node arm refuses
    -- Fall through to the collection arm, which the owner satisfies.
    simp [checkOrdered, hf, hany]  -- the owner arm still says yes

-- A reader with no node grant holds a collection permission exactly when it
-- is a read: the reader's whole reach, end to end through the check.
theorem reader_alone_reaches_only_reads (node : Grant)  -- theorem: a reader alone reaches the reads
    -- The identity holds no node permission at all.
    (hn : ∀ q, node q = false) (p : Perm) :  -- assume no node permission
    -- A reader's check says yes exactly for the reads.
    checkOrdered node [.rReader] p = isRead p := by  -- the check is the reads
  -- The node arm refuses, so the reader's row decides.
  simp [checkOrdered, nodeCheck, anyGrant, relGrants, hn]  -- unfold to the reader's row

-- Reading the node arm first and then the relations gives the same answer as
-- their unordered union: the order only affects cost.
theorem order_only_affects_cost (node : Grant) (rels : Relations) (p : Perm) :  -- theorem: order only affects cost
    -- The ordered check...
    (checkOrdered node rels p =  -- the ordered check
    -- ...equals the unordered union.
    checkUnion node rels p) := by  -- equals the union
  -- Split on whether the node arm says yes.
  by_cases hn : nodeCheck node p = true  -- split on the node arm
  -- A yes from the node arm: both say yes and stop.
  · simp [checkOrdered, checkUnion, hn]  -- the node arm says yes
  -- A refusal from the node arm: both fall through to the relations.
  · have hf : nodeCheck node p = false := by simpa using hn  -- the node arm refuses
    -- Both now read the collection arm alone.
    simp [checkOrdered, checkUnion, hf]  -- both read the relations

-- The fixed-target parent arrow is a stored-parent `TupleToUserset` with
-- exactly one parent tuple, to the node: the engine change is sound.
theorem one_parent_tuple_arrow (nodeAt : String → Grant) (rels : Relations)  -- theorem: one parent tuple is the fixed arrow
    (p : Perm) :  -- the permission asked
    -- The stored-parent arrow with one tuple, to the node...
    (tupleToUserset nodeAt [fixedParent] rels p =  -- the stored arrow with one parent
    -- ...is the fixed arrow: the node object's arm, then the relations.
    checkOrdered (nodeAt fixedParent) rels p) := by  -- equals the fixed arrow
  -- Split on what the mapped permission at the node object answers.
  by_cases h : nodeCheck (nodeAt fixedParent) p = true  -- split on the node object answer
  -- It answers yes: both roads stop at the parent and say yes.
  · simp [tupleToUserset, anyParent, checkOrdered, fixedParent, h]  -- it says yes
  -- It answers no: both roads fall through to the collection arm.
  · have hf : nodeCheck (nodeAt fixedParent) p = false := by simpa using h  -- it says no
    -- Both now read the relations alone.
    simp [tupleToUserset, anyParent, checkOrdered, fixedParent, hf]  -- both read the relations

-- With no parent tuple the stored arrow reaches no parent, so the parent
-- arrow grants nothing and only the collection arm is read: the stored shape
-- needs the tuple the fixed arrow omits.
theorem no_parent_tuple_grants_only_relations (nodeAt : String → Grant)  -- theorem: no parent tuple grants only the relations
    (rels : Relations) (p : Perm) :  -- the permission asked
    -- The stored arrow with no parent tuple...
    (tupleToUserset nodeAt [] rels p =  -- the stored arrow with no parent
    -- ...is the collection arm alone.
    anyGrant rels p) := by  -- equals the relations alone
  -- The parent walk over the empty list grants nothing.
  simp [tupleToUserset, anyParent]  -- the empty parent walk grants nothing

-- What the collection relationship call finds when it looks up the
-- collection it names.
inductive Lookup where  -- the lookup's outcome
  -- The collection exists and its definition reads.
  | found  -- found and readable
  -- No collection has the name.
  | missing  -- no such collection
  -- The collection exists, but its stored definition does not decode; its
  -- indexes name it, so its ID (and so its owner) is known.
  | unreadable  -- found but unreadable
  -- As `unreadable`, but its indexes name no single collection for its
  -- version (another collection or a damaged entry claims it, or the indexes
  -- cannot be read), so its owner cannot be known.
  | unreadableUnnamed  -- unreadable, owner unknown
  -- Two equal outcomes are the same outcome.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- What the call answers a grant or revoke of `reader` for a named DID.
inductive Answer where  -- the call's answer
  -- The change is made.
  | allowed  -- allowed
  -- `not authorized to perform operation. Permission: ...`
  | notAuthorized  -- refused
  -- `collection '<name>' not found`
  | notFound  -- no such collection
  -- The definition's read error, `failed to deserialize schema ...`.
  | readError  -- the read error
  -- Two equal answers are the same answer.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- Whether the call recognises the granter's authority on what it found. A
-- node admin's needs no collection. The owner's is read on the collection's
-- ID, which the name and version indexes give without the definition, so an
-- unreadable collection still has its owner; a missing one has none.
def recognised : Granter → Lookup → Bool  -- authority as the call sees it
  -- A node admin, whatever the lookup found.
  | .gNodeAdmin, _ => true  -- an admin is always recognised
  -- The owner of a readable collection.
  | .gOwner, .found => true  -- the owner of what was found
  -- The owner of an unreadable collection, recognised without it.
  | .gOwner, .unreadable => true  -- the owner of what cannot be read
  -- Nobody else.
  | _, _ => false  -- no authority

-- The call's answer, in its order: authority first, the collection last.
def answer (g : Granter) (l : Lookup) : Answer :=  -- what the caller hears
  -- With authority, the collection decides...
  if recognised g l then  -- authority recognised
    match l with  -- what the lookup found
    | .found => .allowed  -- the change is made
    | .missing => .notFound  -- no such collection
    | .unreadable => .readError  -- the read error
    | .unreadableUnnamed => .readError  -- the read error
  -- ...and without it, the plain refusal.
  else .notAuthorized  -- refused

-- On a readable collection the answer is the authority table.
theorem answer_found_is_may_grant (g : Granter) :  -- theorem: found answers as mayGrant
    -- Allowed exactly when the table allows a reader to a DID.
    (answer g .found = .allowed ↔ mayGrant g .rReader .tDid = true) := by  -- the two agree
  -- Every granter is one of finitely many.
  cases g <;> decide  -- check each granter

-- A reader or a stranger hears the same for an unreadable collection as for
-- a missing one, so it cannot tell the two apart; the same holds when the
-- unreadable collection's owner cannot be known.
theorem outsiders_cannot_tell_unreadable_from_missing (g : Granter)  -- theorem: no leak to outsiders
    (hOwner : g ≠ .gOwner) (hAdmin : g ≠ .gNodeAdmin) :  -- neither owner nor admin
    -- The unreadable answers are the missing answer.
    answer g .unreadable = answer g .missing ∧  -- the same words
    answer g .unreadableUnnamed = answer g .missing := by  -- the same words again
  -- Every granter is one of finitely many; owner and admin are excluded.
  cases g <;> simp_all [answer, recognised]  -- check each granter

-- The owner and a node admin hear why an unreadable collection fails.
theorem owner_and_admin_hear_the_read_error :  -- theorem: the authorities are told
    -- The owner hears the read error...
    answer .gOwner .unreadable = .readError ∧  -- the owner is told
    -- ...and so does a node admin.
    answer .gNodeAdmin .unreadable = .readError := by  -- an admin is told
  -- Both rows answer at once.
  decide  -- the table answers both

-- When the indexes name no single collection, this collection's owner cannot
-- be told apart from a rival claimant, so only a node admin is told and the
-- owner hears what a missing collection says.
theorem an_unnamed_owner_is_not_told :  -- theorem: no owner without a name
    -- The owner is refused...
    answer .gOwner .unreadableUnnamed = answer .gOwner .missing ∧  -- as for a missing one
    -- ...and a node admin still hears the read error.
    answer .gNodeAdmin .unreadableUnnamed = .readError := by  -- an admin is told
  -- Both rows answer at once.
  decide  -- the table answers both

-- The owner of a collection that does not exist owns nothing and is refused.
theorem the_owner_of_a_missing_collection_is_refused :  -- theorem: no owner without a collection
    -- A missing collection refuses its former owner.
    answer .gOwner .missing = .notAuthorized := by  -- refused
  -- The row answers at once.
  decide  -- the table refuses

-- An unreadable collection is never changed, whoever asks.
theorem unreadable_never_allows (g : Granter) :  -- theorem: nothing written
    -- No granter's change is made, whether the owner is known or not.
    answer g .unreadable ≠ .allowed ∧ answer g .unreadableUnnamed ≠ .allowed := by  -- never allowed
  -- Every granter is one of finitely many.
  cases g <;> decide  -- check each granter

-- RED: a call that, once the owner of an unreadable collection is recognised,
-- writes the relation on the ID the indexes gave instead of answering with
-- the read error.
def writesOnIndexId (g : Granter) (l : Lookup) : Answer :=  -- the mutant that writes
  -- The recognised owner's change is made...
  if recognised g l ∧ l = .unreadable then .allowed  -- written blind
  -- ...and the real answer otherwise.
  else answer g l  -- unchanged elsewhere

-- RED: without the last step's guard, an unreadable collection is changed.
theorem writing_on_the_index_id_changes_an_unreadable_collection :  -- theorem: the write is visible
    -- The owner's change goes through.
    writesOnIndexId .gOwner .unreadable = .allowed := by  -- allowed
  -- The answer is concrete.
  decide  -- the mutant writes

-- RED: a call that answers every caller of an unreadable collection with the
-- read error.
def leaky (g : Granter) (l : Lookup) : Answer :=  -- the mutant that leaks
  -- The read error for anyone...
  if l = .unreadable then .readError  -- told to everyone
  -- ...and the real answer otherwise.
  else answer g l  -- unchanged elsewhere

-- RED: with the leak, a stranger tells an unreadable collection from a
-- missing one.
theorem leaky_lets_a_stranger_tell :  -- theorem: the leak is visible
    -- The stranger's two answers differ.
    leaky .gStranger .unreadable ≠ leaky .gStranger .missing := by  -- they differ
  -- Both answers are concrete.
  decide  -- the mutant leaks

-- RED: a call that reads the owner from the definition, so an unreadable
-- collection has no owner.
def fromDefinition (g : Granter) (l : Lookup) : Answer :=  -- the mutant that loses the owner
  -- The owner of an unreadable collection is not recognised...
  if g = .gOwner ∧ l = .unreadable then .notAuthorized  -- the owner is lost
  -- ...and the real answer otherwise.
  else answer g l  -- unchanged elsewhere

-- RED: reading the owner from the definition leaves the owner of an
-- unreadable collection only the refusal a stranger gets.
theorem owner_from_definition_is_not_told :  -- theorem: the owner is not told
    -- The owner hears the stranger's refusal, not the read error.
    fromDefinition .gOwner .unreadable = answer .gStranger .unreadable ∧  -- a stranger's answer
    fromDefinition .gOwner .unreadable ≠ .readError := by  -- not the read error
  -- Both answers are concrete.
  decide  -- the mutant hides it

-- The scan that names an unreadable collection, as
-- `DbTxn::collection_id_from_indexes` runs it. The name index gives the
-- active version; every `/collection/version/{collection_id}/{version_id}`
-- key is then read, and the keys for that version are its claimants.

-- The collection ID part of one version index key.
inductive IdPart where  -- what the key's collection ID decodes to
  -- `OrphanCollectionID`: a migration placeholder's entry.
  | orphan  -- a placeholder, skipped
  -- A non-empty UTF-8 collection ID.
  | id (n : Nat)  -- a collection that claims the version
  -- An empty or non-UTF-8 collection ID: a claimant nobody can tell apart.
  | damaged  -- a damaged claimant
  -- Two equal parts are the same part.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- One version index key: the collection ID part and the version it names.
structure VersionEntry where  -- one key the scan reads
  -- The collection ID part.
  collection : IdPart  -- who claims the version
  -- The version ID part.
  version : Nat  -- the version claimed
  -- Two equal entries are the same entry.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- The collection IDs that claim version `v`, in scan order; orphans, damaged
-- entries and other versions add none.
def claimantIds (v : Nat) (es : List VersionEntry) : List Nat :=  -- the claimants
  -- Keep each decodable claimant of `v`.
  es.filterMap fun e =>  -- one entry at a time
    if e.version = v then  -- an entry for this version
      match e.collection with  -- its collection ID part
      | .id n => some n  -- a claimant
      | _ => none  -- an orphan or a damaged entry
    else none  -- another version

-- Whether a damaged entry claims version `v`.
def damagedClaim (v : Nat) (es : List VersionEntry) : Bool :=  -- a damaged claimant?
  -- Any entry for `v` whose collection ID does not decode.
  es.any fun e => e.version = v && e.collection = .damaged  -- seen, not skipped

-- The collection the scan names for version `v`: the one claimant, when every
-- claimant is the same collection and no damaged entry claims it; none
-- otherwise.
def nameOf (v : Nat) (es : List VersionEntry) : Option Nat :=  -- the named collection
  -- A damaged claimant names none.
  if damagedClaim v es then none  -- cannot be told apart
  else  -- otherwise the decodable claimants decide
    match claimantIds v es with  -- the claimants, in order
    | [] => none  -- nobody claims it
    | n :: rest => if rest.all (· == n) then some n else none  -- one collection, or none

-- The owner check runs on the named collection: a caller is recognised as the
-- owner exactly when it owns the collection the scan names.
def scanRecognises (owns : Nat → Bool) (v : Nat) (es : List VersionEntry) : Bool :=  -- owner?
  -- No name, no owner.
  match nameOf v es with  -- what the scan named
  | some n => owns n  -- the owner relation on the named ID
  | none => false  -- nobody is recognised

-- The lookup the call builds for an unreadable collection `me` whose active
-- version is `v`: its owner is known exactly when the scan names `me`.
def unreadableLookup (me v : Nat) (es : List VersionEntry) : Lookup :=  -- the lookup
  -- Named: the owner relation on `me` decides.
  if nameOf v es = some me then .unreadable  -- the owner is known
  -- Not named: no owner can be known.
  else .unreadableUnnamed  -- the owner is not known

-- Who asks, as the lookup is built: an anonymous caller names no identity, so
-- it can be neither the owner nor a node admin. The scan that names an
-- unreadable collection is only run for a caller that has one, which is what
-- keeps an anonymous refusal from reading every collection's versions.
inductive Ask where  -- who the call is for
  -- No identity: refused before anything the scan could name is read.
  | anonymous  -- no identity
  -- A named DID: its authority on the collection is checked.
  | named  -- one identity
  -- Two equal asks are the same ask.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- Whether the scan runs for `ask`: only a named caller's authority can depend
-- on the collection the scan names.
def scans (ask : Ask) : Bool :=  -- does the lookup scan?
  match ask with  -- who asks
  | .anonymous => false  -- refused before the scan
  | .named => true  -- the owner is checked on what it names

-- The lookup the call builds for an unreadable collection `me` whose active
-- version is `v`, for `ask`: an anonymous caller is refused before the scan,
-- so it never learns the name; a named caller's owner is known exactly when
-- the scan names `me`.
def askedLookup (ask : Ask) (me v : Nat) (es : List VersionEntry) : Lookup :=  -- the lookup
  -- The scan does not run: the collection is unreadable, its owner unknown.
  if !scans ask then .unreadableUnnamed  -- no scan, no name
  -- The scan runs, and decides as it does for every caller.
  else unreadableLookup me v es  -- the scan decides

-- An anonymous caller never triggers the scan, so it can never be recognised
-- on what the scan names; it hears the plain refusal for an unreadable
-- collection, exactly as for a missing one.
theorem an_anonymous_lookup_does_not_scan :  -- theorem: no scan without identity
    -- The anonymous lookup never reads the version index.
    scans .anonymous = false ∧  -- no scan
    -- It is never the lookup the scan named.
    askedLookup .anonymous 0 0 [] = .unreadableUnnamed := by  -- no name either
  -- Both sides reduce.
  decide  -- the anonymous lookup is the unnamed one

-- RED: a lookup that scans for everyone names an owner it would then refuse,
-- paying for every collection's versions on a request that cannot use them.
def scansForEveryone (_ask : Ask) : Bool := true  -- the mutant always scans

-- The mutant reads the version index for an anonymous caller too.
theorem red_scan_for_everyone_reads_for_the_anonymous (me v : Nat)  -- theorem: the mutant scans
    (es : List VersionEntry) (h : nameOf v es = some me) :  -- a version the scan names
    -- The mutant's anonymous lookup is the scanned one...
    (if !scansForEveryone .anonymous then .unreadableUnnamed  -- not the anonymous lookup
      else unreadableLookup me v es) = .unreadable := by  -- the scanned lookup
  -- It runs the scan, which names `me`.
  simp [scansForEveryone, unreadableLookup, h]  -- the mutant scanned

-- Every member of a list whose `all (· == n)` holds is `n`.
theorem all_eq_mem {n x : Nat} {rest : List Nat}  -- lemma: all equal means each equal
    (hall : rest.all (· == n) = true) (hx : x ∈ n :: rest) : x = n := by  -- x is n
  -- The head is `n`; a tail member is `n` by `all`.
  simp only [List.all_eq_true, beq_iff_eq] at hall  -- every tail member is n
  cases hx with  -- head or tail
  | head => rfl  -- the head
  | tail _ h => exact hall x h  -- a tail member

-- A decodable entry for `v` is one of its claimants.
theorem mem_claimantIds {n v : Nat} {es : List VersionEntry}  -- lemma: an entry claims
    (h : ⟨.id n, v⟩ ∈ es) : n ∈ claimantIds v es := by  -- n is a claimant
  -- The entry itself is the witness.
  simp only [claimantIds, List.mem_filterMap]  -- unfold the claimants
  exact ⟨_, h, by simp⟩  -- the entry maps to n

-- A collection the scan names is a claimant of the version.
theorem nameOf_mem {n v : Nat} {es : List VersionEntry}  -- lemma: the name is a claimant
    (h : nameOf v es = some n) : n ∈ claimantIds v es := by  -- n claims the version
  -- Only the one-claimant branch names a collection.
  unfold nameOf at h  -- look at the branches
  split at h  -- damaged or not
  · cases h  -- a damaged claimant names none
  · split at h  -- empty or not
    · cases h  -- nobody claims it
    · rename_i m rest heq  -- the claimants are m :: rest
      split at h  -- one collection or more
      · cases h; rw [heq]; exact List.mem_cons_self _ _  -- n is the head
      · cases h  -- more than one names none

-- The scan never names a rival: when the collection's own entry for its
-- version is in the index, the name is that collection's or none.
theorem the_scan_never_names_a_rival {me v n : Nat} {es : List VersionEntry}  -- theorem: no rival
    (hme : ⟨.id me, v⟩ ∈ es) (h : nameOf v es = some n) : n = me := by  -- the name is me
  -- Both are claimants, and a named version has one claimant.
  have hm := mem_claimantIds hme  -- me claims it
  unfold nameOf at h  -- look at the branches
  split at h  -- damaged or not
  · cases h  -- a damaged claimant names none
  · split at h  -- empty or not
    · cases h  -- nobody claims it
    · rename_i m rest heq  -- the claimants are m :: rest
      split at h  -- one collection or more
      · rename_i hall  -- every claimant is m
        cases h  -- n is m
        rw [heq] at hm  -- me is among m :: rest
        exact (all_eq_mem hall hm).symm  -- so me is m
      · cases h  -- more than one names none

-- Two collections claiming the version name neither.
theorem a_rival_claimant_names_none {me r v : Nat} {es : List VersionEntry}  -- theorem: a rival names none
    (hme : ⟨.id me, v⟩ ∈ es) (hr : ⟨.id r, v⟩ ∈ es) (hne : r ≠ me) :  -- both claim v
    nameOf v es = none := by  -- neither is named
  -- A name would be both me and r.
  cases h : nameOf v es with  -- named or not
  | none => rfl  -- none, as claimed
  | some n =>  -- named n
    have h1 := the_scan_never_names_a_rival hme h  -- n is me
    have h2 := the_scan_never_names_a_rival hr h  -- n is r
    exact absurd (h2.symm.trans h1) hne  -- r is me, a contradiction

-- A damaged claimant of the version names none.
theorem a_damaged_claimant_names_none {v : Nat} {es : List VersionEntry}  -- theorem: damage names none
    (hd : ⟨.damaged, v⟩ ∈ es) : nameOf v es = none := by  -- none is named
  -- The damaged entry is seen before the claimants decide.
  have : damagedClaim v es = true := by  -- the scan sees it
    simp only [damagedClaim, List.any_eq_true]  -- some entry is damaged
    exact ⟨_, hd, by simp⟩  -- this one
  simp [nameOf, this]  -- the damaged branch

-- A placeholder's orphan entry changes nothing, wherever it sits.
theorem orphan_entries_are_skipped (v w : Nat) (es : List VersionEntry) :  -- theorem: orphans skipped
    nameOf v (⟨.orphan, w⟩ :: es) = nameOf v es := by  -- the same name
  -- An orphan is neither a claimant nor damaged.
  by_cases hw : w = v <;> simp [nameOf, claimantIds, damagedClaim, hw]  -- both versions

-- The collection's own entry alone (beside orphans and other versions) names
-- it, so its owner is recognised.
theorem the_own_entry_names_the_collection (me v : Nat) :  -- theorem: the owner is named
    nameOf v [⟨.orphan, v⟩, ⟨.id me, v⟩, ⟨.id (me + 1), v + 1⟩] = some me := by  -- named
  -- The orphan and the other version add no claimant.
  simp [nameOf, claimantIds, damagedClaim]  -- one claimant, me

-- A rival's owner is never recognised as this collection's owner: whoever does
-- not own `me` is refused, whatever else the index holds.
theorem a_rival_owner_is_not_recognised {me v : Nat} {es : List VersionEntry}  -- theorem: no rival owner
    (owns : Nat → Bool) (hme : ⟨.id me, v⟩ ∈ es) (hnot : owns me = false) :  -- not me's owner
    scanRecognises owns v es = false := by  -- not recognised
  -- The only name the scan gives is me.
  unfold scanRecognises  -- the owner check on the name
  split  -- named or not
  · rename_i n h  -- named n
    rw [the_scan_never_names_a_rival hme h]; exact hnot  -- n is me, not owned
  · rfl  -- nobody is recognised

-- `unreadableUnnamed` is what a rival or damaged claimant leaves, so the
-- owner hears what a missing collection says.
theorem a_rival_or_damaged_claimant_leaves_the_owner_unnamed {me v : Nat}  -- theorem: derived unnamed
    {es : List VersionEntry} (hme : ⟨.id me, v⟩ ∈ es)  -- the own entry is there
    (h : (∃ r, ⟨.id r, v⟩ ∈ es ∧ r ≠ me) ∨ ⟨.damaged, v⟩ ∈ es) :  -- a rival or damage
    unreadableLookup me v es = .unreadableUnnamed ∧  -- unnamed
    answer .gOwner (unreadableLookup me v es) = answer .gOwner .missing := by  -- refused as missing
  -- Either way the scan names none.
  have hnone : nameOf v es = none := by  -- none is named
    rcases h with ⟨r, hr, hne⟩ | hd  -- a rival or damage
    · exact a_rival_claimant_names_none hme hr hne  -- a rival
    · exact a_damaged_claimant_names_none hd  -- damage
  have hl : unreadableLookup me v es = .unreadableUnnamed := by  -- the lookup is unnamed
    simp [unreadableLookup, hnone]  -- not named me
  exact ⟨hl, by rw [hl]; decide⟩  -- and the owner is refused

-- RED: a scan that names the first claimant it reads.
def pickFirst (v : Nat) (es : List VersionEntry) : Option Nat :=  -- the mutant that picks
  -- The first claimant, whoever else claims the version.
  (claimantIds v es).head?  -- first wins

-- RED: picking the first claimant recognises a rival collection's owner as
-- this one's: collection 1's version 7 is also claimed by collection 2, read
-- first, and the owner of 2 alone is recognised, while the real scan refuses.
theorem picking_a_claimant_lets_a_stranger_tell :  -- theorem: the pick is visible
    (match pickFirst 7 [⟨.id 2, 7⟩, ⟨.id 1, 7⟩] with  -- the mutant's name
      | some n => n == 2 | none => false) = true ∧  -- the rival's owner is recognised
    scanRecognises (· == 2) 7 [⟨.id 2, 7⟩, ⟨.id 1, 7⟩] = false := by  -- the real scan refuses
  -- Both answers are concrete.
  decide  -- the mutant leaks

-- RED: a scan that skips a damaged claimant names a collection the index
-- cannot vouch for.
def skipsDamaged (v : Nat) (es : List VersionEntry) : Option Nat :=  -- the mutant that skips
  -- The claimants alone decide; damage is ignored.
  match claimantIds v es with  -- the claimants, in order
  | [] => none  -- nobody claims it
  | n :: rest => if rest.all (· == n) then some n else none  -- one collection, or none

-- RED: skipping the damaged entry names collection 1 although a claimant that
-- cannot be told apart from it claims its version too; the real scan names none.
theorem skipping_a_damaged_claimant_names_the_version :  -- theorem: the skip is visible
    skipsDamaged 7 [⟨.damaged, 7⟩, ⟨.id 1, 7⟩] = some 1 ∧  -- the mutant names it
    nameOf 7 [⟨.damaged, 7⟩, ⟨.id 1, 7⟩] = none := by  -- the real scan does not
  -- Both answers are concrete.
  decide  -- the mutant names it

/-! ## Two collections in one decision: `set-migration` and the batch that expands

Some requests name more than one collection and must decide every one of them
before writing to any: `set-migration` names a source collection version and a
destination collection version (and adoption of a pre-registered placeholder is
a second, later migration decision), and a version delete expands its set to the
parent's `@chunk` collections. Where one collection is decided, the rule is: the
caller must hold `set-migration` / `patch-collection` on each target, or on the
node object. A target that names no stored version has no collection behind it
and contributes no arm at all.

What this part proves:

- `two_targets_need_each` (`two_targets_need_both`): a two-target request is
  allowed exactly when each target's own authority allows it. Checking only one
  target — the source of a migration, say — admits a caller the other target
  refuses.
- `unknown_target_contributes_no_arm` (`unknown_target_drops_its_arm`): a target
  with no collection falls back to the node arm, so an unknown destination never
  silently allows a migration the destination's owner would refuse, and two
  unknown targets ask the node alone.
- `adoption_is_a_second_decision` (`adoption_needs_set_migration`): adopting a
  pre-registered placeholder or an inline lens onto a new version is its own
  `set-migration` decision on the patched collection, so a caller holding
  `patch-collection` alone cannot attach a lens to a collection's edge.

Rust: `crates/database/db/src/definition/migration/set.rs`
`DB::check_migration_access_in_txn`, `DB::set_migration_in_txn_with_store`;
`crates/database/db/src/definition/patch/store.rs` `DB::store_new_version`
(the `attaches_lens` check); `crates/database/db/src/collection/ops/version.rs`
`DeleteVersions::delete_selected_versions`, `DeleteVersions::check_versions_patch_access_in_txn`.
-/
namespace NacCollectionScope  -- the model's namespace, continued

-- A request's target: a real collection, a version no build has produced (no
-- collection behind it), or — for the batch that expands to a parent's
-- `@chunk` children — the children it adds to its own set.
inductive TargetKind where  -- what a target resolves to
  -- A stored collection version, decided on its own collection's object.
  | known  -- a real collection
  -- A version no build has produced: no collection arm, decided on the node.
  | unknown  -- no collection behind it
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- One target in a request, with the caller's authority on it.
structure Named where  -- one target of a multi-target request
  -- What the target resolves to.
  kind : TargetKind  -- a real collection or nothing
  -- The caller holds the permission on this target's own collection.
  holdsCollection : Bool  -- the collection arm says yes
  -- The caller holds the same permission node-wide.
  holdsNode : Bool  -- the node arm says yes
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- One target's own decision, as the code makes it: a real collection takes
-- either arm, and a target with no collection takes the node arm alone.
def targetAllows (t : Named) : Bool :=  -- does this target allow the request?
  match t.kind with  -- look at what the target resolves to
  -- A real collection: the collection's own authority, or the node's.
  | .known => t.holdsCollection || t.holdsNode  -- either arm allows it
  -- No collection: the node arm alone decides it.
  | .unknown => t.holdsNode  -- only the node arm applies

-- A two-target request is all-or-nothing: the change lands only when every
-- target allows it. (The model's Rust is one transaction per request, so a
-- refused target leaves the other untouched.)
def twoAllows (a b : Named) : Bool :=  -- does the whole request allow the change?
  -- Both targets must allow it.
  targetAllows a && targetAllows b  -- every target must say yes

-- A `set-migration` target fails closed on the same rule as every other
-- target: a version no build has produced has no collection behind it, so it
-- takes the node arm. Rust checks the known side and then the node arm when
-- either side is unknown (`DB::check_migration_access_in_txn` in
-- `crates/database/db/src/definition/migration/set.rs`), and
-- `defra.acp.nac_collection_scope.set_migration` in `reqs/defra/acp.md`.
def migrationTargetAllows (t : Named) : Bool :=  -- does this migration target allow it?
  match t.kind with  -- look at what the target resolves to
  -- A real collection: its own arm, or the node's.
  | .known => t.holdsCollection || t.holdsNode  -- either arm allows it
  -- No collection: the node arm alone, exactly as a delete target.
  | .unknown => t.holdsNode  -- only the node arm applies

-- A migration with one unknown side needs the node grant as well as the known
-- collection's, which is what
-- `set_migration_checks_source_destination_and_placeholder_adoption` exercises:
-- Alice owns the source and the destination version is not local, so she needs
-- `set-migration` on the node too.
theorem migration_mixed_unknown_needs_the_node (knownColl knownNode : Bool) :  -- theorem: an unknown side needs the node
    -- A request pairing a known side with an unknown one...
    ((migrationTargetAllows ⟨.known, knownColl, knownNode⟩ &&
      migrationTargetAllows ⟨.unknown, false, knownNode⟩) =  -- the known and the unknown side
    -- ...is allowed only when the node arm says yes as well.
    ((knownColl || knownNode) && knownNode)) := by  -- both, with the node arm
  -- The two rows of the table are definitional.
  cases knownColl <;> cases knownNode <;> rfl  -- the table says so, per answer

theorem migration_both_unknown_asks_the_node (node : Bool) :  -- theorem: two unknown targets ask the node once
    -- A request whose two targets are unknown...
    (migrationTargetAllows ⟨.unknown, true, node⟩ =  -- the first unknown target
    -- ...takes the one node answer, shared by both.
    migrationTargetAllows ⟨.unknown, false, node⟩) := by  -- the second unknown target
  -- Both rows are definitional in `node`.
  rfl  -- the table says so

-- Adopting a pre-registered placeholder or an inline lens onto a new version
-- is its own `set-migration` decision: holding `patch-collection` alone is not
-- enough. The patch's `patch-collection` decision and the adoption's
-- `set-migration` decision are two targets of the same change.
theorem adoption_needs_set_migration (patchAllows adoptionAllows : Bool) :  -- theorem: adoption needs set-migration
    -- A caller holding no node-wide permission at all, so each collection's
    -- own authority decides its target...
    (twoAllows ⟨.known, patchAllows, false⟩ ⟨.known, adoptionAllows, false⟩ = true ↔  -- the change allows it
    -- ...lands only when both the patch and the adoption decide yes.
    (patchAllows = true ∧ adoptionAllows = true)) := by  -- both decisions say yes
  -- With both node arms false, each target's own collection arm decides it.
  simp [twoAllows, targetAllows, Bool.and_eq_true]  -- reduce each target to its own arm

-- Close the namespace.
end NacCollectionScope  -- close the namespace
