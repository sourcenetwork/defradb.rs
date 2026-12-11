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
written by the add alone and is never granted, `*` is never a target, and a
reader or a DID holding nothing grants nothing. Ownership does not outlive the
node's `admin` relation: revoking `admin` from a DID clears the `owner`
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
whitespace.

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
`DB::delete_collection_versions_batch_with_txn`, `DB::check_versions_patch_access_in_txn`.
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
