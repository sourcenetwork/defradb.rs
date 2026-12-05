/-! # A collection is scoped to its creator in node access control

The story, in plain words. With node access control (NAC) on, a collection is
its own object with four relations: `owner`, `manager`, `writer` and `reader`.
The relations nest: a manager holds every permission a writer holds, a writer
every permission a reader holds, and the owner holds everything. Every
decision on a collection asks two things and takes yes from either: the node
arm (the same permission on the node object, so a node-wide grant works on
every collection) and the collection arm (the relations stored on that
collection). The collection's parent is always the node, and it is implicit:
no parent tuple is stored, the check knows the parent from the collection's ID
and reads the node arm first.

The tiers are fixed. A reader reads and lists what the collection owns:
`get-collection`, `read-document`, `list-index` and `list-encrypted-index`. A
writer also changes documents: `update-document` and `delete-document`. A
manager also changes the collection itself: `patch-collection`, `new-index`,
`delete-index`, `new-encrypted-index`, `delete-encrypted-index`,
`set-migration` and `truncate-collection`. The owner alone deletes the
collection, and the owner grants any of `reader`, `writer` and `manager` on
it; the node's own identity grants or revokes any of `reader`, `writer` and
`manager` on any collection, which is how a collection with no owner gets its
first relation, and `owner` is never
granted or revoked through that call. A revoke takes the same authority as a
grant of the relation it removes, so a manager revokes only a reader's or a
writer's relation.

What this file proves:

1. A node-wide grant is a grant on every collection (`node_grant_works`).
2. The owner of a collection holds every collection permission
   (`owner_holds_every`).
3. A stronger relation holds every permission a weaker one holds, so
   `manager ⊇ writer ⊇ reader` and the owner holds all three
   (`stronger_holds_every_weaker`).
4. Each tier stops where the next begins: a reader cannot write, patch, index,
   migrate or truncate; a writer cannot patch, index, migrate, truncate or
   delete the collection; a manager cannot delete the collection or grant
   `manager` (`reader_cannot_*`, `writer_cannot_*`, `manager_cannot_*`).
5. With no node grant and no relation on a collection, an identity holds
   nothing on it (`nothing_without_grant_or_relation`).
6. Reading the node arm first and then the collection's relations gives the
   same answer as their unordered union, so the order only affects cost
   (`order_only_affects_cost`).
7. The fixed-target parent arrow (parent is constantly the node) is the same
   as the engine's stored-parent `TupleToUserset` with exactly one parent
   tuple to the node (`one_parent_tuple_arrow`), and with no parent tuple it
   grants only the collection arm (`no_parent_tuple_grants_only_relations`),
   so dropping the stored tuple for the fixed arrow is sound.
8. The collection relationship call hands out exactly the authority the
   requirements give it: the collection's owner may name any relation, a
   manager only `reader` or `writer`, and the node's own identity any of the
   three, which is how an ownerless collection gets one; `owner` is refused
   to everyone (`mayGrant` and its theorems).

Rust owner: `crates/engine/acp/src/nac/policy.rs` `create_node_policy` (the
node policy and its `owner`/`admin`/permission relations), the collection
policy to be added beside it; `crates/engine/acp/src/nac/permission.rs`
`NodePermission`; `crates/database/db/src/access/nac.rs`
`DB::check_node_access_as` and `DB::check_node_access_in_txn` (the check and
its order); `crates/building-blocks/zanzibar/src/engine/evaluate.rs`
`PermissionEngine::evaluate_expr_inner` (`RelationExpression::Union` and
`RelationExpression::TupleToUserset`). `mayGrant` models the collection
relationship call to be added beside the node one, whose refusal order it
follows: `crates/database/db/src/nac/write.rs`
`NacManager::decide_relationship`.

The code these tiers describe lands in phase 2, with its
`acp::nac::collection_scope::*` tests; this file fixes the tiers it must meet.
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
  -- `update-document`: may change the collection's documents.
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
  -- Granting the `manager` relation, which only the owner may do.
  | grantManager  -- the owner-only grant
  -- Two equal permissions are the same permission.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- The four relations a collection object carries.
inductive Relation where  -- the relation type
  -- `owner`: the DID that created the collection.
  | rOwner  -- the owner relation
  -- `manager`: may change the collection, grant and revoke readers and
  -- writers.
  | rManager  -- the manager relation
  -- `writer`: may read and write the collection's documents.
  | rWriter  -- the writer relation
  -- `reader`: may read the collection's documents.
  | rReader  -- the reader relation
  -- Two equal relations are the same relation.
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- Whether holding relation `r` grants permission `p` on that collection.
def relGrants : Relation → Perm → Bool  -- what a relation grants
  -- The owner grants every collection permission, the delete and the
  -- manager grant included.
  | .rOwner, _ => true  -- the owner grants everything
  -- A manager patches the collection.
  | .rManager, .patchCollection => true  -- a manager patches
  -- A manager truncates the collection.
  | .rManager, .truncateCollection => true  -- a manager truncates
  -- A manager adds an index.
  | .rManager, .newIndex => true  -- a manager adds an index
  -- A manager deletes an index.
  | .rManager, .deleteIndex => true  -- a manager deletes an index
  -- A manager adds an encrypted index.
  | .rManager, .newEncryptedIndex => true  -- a manager adds an encrypted index
  -- A manager deletes an encrypted index.
  | .rManager, .deleteEncryptedIndex => true  -- a manager deletes an encrypted index
  -- A manager sets a migration.
  | .rManager, .setMigration => true  -- a manager sets a migration
  -- A manager updates a document, as a writer does.
  | .rManager, .updateDocument => true  -- a manager updates documents
  -- A manager deletes a document, as a writer does.
  | .rManager, .deleteDocument => true  -- a manager deletes documents
  -- A manager reads a document, as a reader does.
  | .rManager, .readDocument => true  -- a manager reads documents
  -- A manager gets the collection, as a reader does.
  | .rManager, .getCollection => true  -- a manager gets the collection
  -- A manager lists the indexes, as a reader does.
  | .rManager, .listIndex => true  -- a manager lists the indexes
  -- A manager lists the encrypted indexes, as a reader does.
  | .rManager, .listEncryptedIndex => true  -- a manager lists the encrypted indexes
  -- A writer updates a document.
  | .rWriter, .updateDocument => true  -- a writer updates
  -- A writer deletes a document.
  | .rWriter, .deleteDocument => true  -- a writer deletes
  -- A writer reads a document.
  | .rWriter, .readDocument => true  -- a writer reads
  -- A writer gets the collection.
  | .rWriter, .getCollection => true  -- a writer gets the collection
  -- A writer lists the indexes.
  | .rWriter, .listIndex => true  -- a writer lists the indexes
  -- A writer lists the encrypted indexes.
  | .rWriter, .listEncryptedIndex => true  -- a writer lists the encrypted indexes
  -- A reader reads a document.
  | .rReader, .readDocument => true  -- a reader reads
  -- A reader gets the collection.
  | .rReader, .getCollection => true  -- a reader gets the collection
  -- A reader lists the indexes.
  | .rReader, .listIndex => true  -- a reader lists the indexes
  -- A reader lists the encrypted indexes.
  | .rReader, .listEncryptedIndex => true  -- a reader lists the encrypted indexes
  -- Nothing else is granted: no tier grants the delete of the collection or
  -- the grant of `manager` but the owner.
  | _, _ => false  -- nothing else is granted

-- How strong a relation is: a manager outranks a writer, a writer a reader,
-- and the owner outranks them all. The numbers only order the relations; any
-- increasing assignment would do.
def relationRank : Relation → Nat  -- the strength of a relation
  -- The owner is the strongest.
  | .rOwner => 3  -- owner ranks highest
  -- A manager comes next.
  | .rManager => 2  -- manager ranks above a writer
  -- A writer comes next.
  | .rWriter => 1  -- writer ranks above a reader
  -- A reader is the weakest.
  | .rReader => 0  -- reader ranks lowest

-- A stronger relation holds every permission a weaker one holds: the
-- relations nest, so `manager ⊇ writer ⊇ reader` and the owner holds all.
theorem stronger_holds_every_weaker (strong weak : Relation) (p : Perm)  -- a stronger relation
    -- The strong relation outranks the weak one.
    (h : relationRank weak ≤ relationRank strong) :  -- it outranks the weaker one
    -- Then whatever the weak one grants, the strong one grants too.
    (relGrants weak p = true → relGrants strong p = true) := by  -- grants carry upward
  -- Every pair of relations, and every permission, is one of finitely many.
  cases strong <;> -- the strong relation, four cases
    cases weak <;> -- the weak relation, four cases
    cases p <;> -- the permission, fifteen cases
    -- In each case the ranks settle it and the grant tables agree.
    simp_all [relGrants, relationRank]  -- the tables and ranks settle every case

-- A reader reads but does not write a document.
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

-- A reader lists an index but does not add or remove one.
theorem reader_cannot_add_an_index : relGrants .rReader .newIndex = false := by  -- a reader may not add an index
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader lists an encrypted index but does not add or remove one.
theorem reader_cannot_add_an_encrypted_index : relGrants .rReader .newEncryptedIndex = false := by  -- a reader may not add an encrypted index
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader lists the collection's indexes but does not remove one.
theorem reader_cannot_delete_an_index : relGrants .rReader .deleteIndex = false := by  -- a reader may not delete an index
  -- The table answers at once.
  decide  -- the table refuses it

-- A reader lists an encrypted index but does not delete one.
theorem reader_cannot_delete_an_encrypted_index : relGrants .rReader .deleteEncryptedIndex = false := by  -- a reader may not delete an encrypted index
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

-- A writer writes documents but does not change the collection.
theorem writer_cannot_patch_the_collection : relGrants .rWriter .patchCollection = false := by  -- a writer may not patch
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not add an index.
theorem writer_cannot_add_an_index : relGrants .rWriter .newIndex = false := by  -- a writer may not add an index
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not remove an index.
theorem writer_cannot_delete_an_index : relGrants .rWriter .deleteIndex = false := by  -- a writer may not delete an index
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not add an encrypted index.
theorem writer_cannot_add_an_encrypted_index : relGrants .rWriter .newEncryptedIndex = false := by  -- a writer may not add an encrypted index
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not delete an encrypted index.
theorem writer_cannot_delete_an_encrypted_index : relGrants .rWriter .deleteEncryptedIndex = false := by  -- a writer may not delete an encrypted index
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not truncate the collection.
theorem writer_cannot_truncate_the_collection : relGrants .rWriter .truncateCollection = false := by  -- a writer may not truncate
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not set the collection's migration.
theorem writer_cannot_set_a_migration : relGrants .rWriter .setMigration = false := by  -- a writer may not set a migration
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not delete the collection.
theorem writer_cannot_delete_the_collection : relGrants .rWriter .deleteCollection = false := by  -- a writer may not delete the collection
  -- The table answers at once.
  decide  -- the table refuses it

-- A writer writes documents but does not grant `manager`.
theorem writer_cannot_grant_a_manager : relGrants .rWriter .grantManager = false := by  -- a writer may not grant manager
  -- The table answers at once.
  decide  -- the table refuses it

-- A manager changes the collection but does not delete it: deleting is the
-- owner's alone.
theorem manager_cannot_delete_the_collection : relGrants .rManager .deleteCollection = false := by  -- a manager may not delete the collection
  -- The table answers at once.
  decide  -- the table refuses it

-- A manager changes the collection but grants only readers and writers, never
-- another manager.
theorem manager_cannot_grant_a_manager : relGrants .rManager .grantManager = false := by  -- a manager may not grant manager
  -- The table answers at once.
  decide  -- the table refuses it

-- The owner alone deletes the collection, which the table records.
theorem owner_deletes_the_collection : relGrants .rOwner .deleteCollection = true := by  -- the owner may delete it
  -- The table answers at once.
  decide  -- the table allows it

-- The owner alone grants `manager`, which the table records.
theorem owner_grants_a_manager : relGrants .rOwner .grantManager = true := by  -- the owner may grant manager
  -- The table answers at once.
  decide  -- the table allows it

-- Who asks to grant or revoke a relation on a collection: the node's own
-- identity, or a DID holding a relation on the collection (or none at all).
inductive Granter where  -- who may change a relation
  -- The node's own identity, the node owner.
  | gNodeOwner  -- the node owner
  -- A DID, by the relation it holds on the collection, `none` for none.
  | gRelation (held : Relation)  -- a DID with that relation
  deriving DecidableEq, Repr  -- equality is decidable and values print

-- A collection's relations that the relationship call may name: `owner` is
-- set once, by the create, and is never granted or revoked through it.
def grantable : Relation → Bool  -- may the call name this relation?
  -- `owner` is never granted or revoked.
  | .rOwner => false  -- never through the call
  -- `reader`, `writer` and `manager` may be named.
  | _ => true  -- the three the call may name

-- Who may grant or revoke relation `r` on a collection: its owner, any of the
-- three; a manager, `reader` or `writer` only; and the node's own identity,
-- any of the three, which is how an ownerless collection gets a relation.
def mayGrant : Granter → Relation → Bool  -- who may change relation `r`
  -- The node's own identity may name any grantable relation.
  | .gNodeOwner, r => grantable r  -- the node owner, any of the three
  -- The collection's owner may name any grantable relation.
  | .gRelation .rOwner, r => grantable r  -- the owner, any of the three
  -- A manager may grant a reader.
  | .gRelation .rManager, .rReader => true  -- a manager grants a reader
  -- A manager may grant a writer.
  | .gRelation .rManager, .rWriter => true  -- a manager grants a writer
  -- Nothing else: a reader, a writer or a DID with no relation may not.
  | _, _ => false  -- nobody else changes a relation

-- The `owner` relation is never granted nor revoked, by anyone.
theorem nobody_grants_the_owner (g : Granter) :  -- theorem: owner is never granted
    -- Every granter refuses the `owner` relation.
    mayGrant g .rOwner = false := by  -- owner is never granted
  -- Every granter falls through for `owner`.
  cases g with
  | gNodeOwner => decide  -- the node owner still refuses `owner`
  | gRelation held => cases held <;> decide  -- every relation refuses `owner`

-- A manager grants a reader and a writer.
theorem manager_grants_readers_and_writers :  -- theorem: a manager grants the two below it
    -- A manager may name a reader.
    mayGrant (.gRelation .rManager) .rReader = true ∧  -- a reader may be granted
    -- And a manager may name a writer.
    mayGrant (.gRelation .rManager) .rWriter = true := by  -- a writer may be granted
  -- Both rows of the table say yes.
  decide  -- the table allows both

-- The relationship call never lets a manager grant another manager.
theorem the_call_never_lets_a_manager_grant_a_manager :  -- theorem: no manager chains
    -- A manager naming a manager is refused.
    mayGrant (.gRelation .rManager) .rManager = false := by  -- no manager chains
  -- The table refuses it.
  decide  -- the table refuses it

-- A reader or a writer changes no relation at all.
theorem readers_and_writers_change_no_relation (p : Relation) :  -- theorem: no relation, no authority
    -- A reader names no relation at all.
    mayGrant (.gRelation .rReader) p = false ∧  -- a reader is refused
    -- A writer names no relation at all either.
    mayGrant (.gRelation .rWriter) p = false := by  -- a writer is refused
  -- Every relation is refused for both.
  cases p <;> decide  -- the table refuses every relation

-- The collection's owner changes exactly the grantable relations, so `owner`
-- is refused to it too.
theorem owner_changes_only_grantable_relations (p : Relation) :  -- theorem: the owner names the grantable ones
    -- The owner's answer is exactly the grantable test.
    mayGrant (.gRelation .rOwner) p = grantable p := by  -- the owner names the grantable relations
  -- The owner row is the grantable test itself.
  cases p <;> decide  -- the table settles every relation

-- The node's own identity grants and revokes every grantable relation,
-- including on an ownerless collection, and a revoke takes exactly the
-- authority a grant of that relation takes.
theorem node_owner_grants_every_relation (p : Relation) :  -- theorem: the node owner names any grantable one
    -- The node owner's answer is exactly the grantable test.
    mayGrant .gNodeOwner p = grantable p := by  -- the node owner may name every grantable relation
  -- The node-owner row is the grantable test itself.
  cases p <;> decide  -- the table settles every relation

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

-- The check as the code runs it: the node arm first, then the relations.
def checkOrdered (node : Grant) (rels : Relations) (p : Perm) : Bool :=  -- the ordered check
  -- A node-wide grant answers at once; otherwise the collection decides.
  if node p then true else anyGrant rels p  -- node arm first, then the relations

-- The same two arms as one unordered union, which the set expression says.
def checkUnion (node : Grant) (rels : Relations) (p : Perm) : Bool :=  -- the unordered union
  -- Either arm saying yes is a yes.
  node p || anyGrant rels p  -- either arm says yes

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
def tupleToUserset (nodeAt : String → Grant) (parents : List String)  -- the engine shape: parents unioned with the relations
    (rels : Relations) (p : Perm) : Bool :=  -- it returns a bool
  -- Either a parent object grants `p`, or the collection's own relations do.
  anyParent nodeAt parents p || anyGrant rels p  -- a parent grants, or the relations do

-- A node-wide grant is a grant on every collection, whatever relations the
-- collection carries and whatever permission is asked for.
theorem node_grant_works (node : Grant) (rels : Relations) (p : Perm)  -- theorem: a node grant works everywhere
    -- The node arm says yes for this permission.
    (h : node p = true) :  -- assume the node arm says yes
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
  -- The node arm refuses, and the empty relation list grants nothing.
  simp [checkOrdered, anyGrant, hn p]  -- unfold both arms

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
  by_cases hn : node p = true  -- split on the node arm
  -- The node arm answers yes: the check stops there.
  · simp [checkOrdered, hn]  -- the node arm says yes
  -- The node arm refuses: the owner grants it anyway.
  · have hf : node p = false := by simpa using hn  -- the node arm refuses
    -- Fall through to the collection arm, which the owner satisfies.
    simp [checkOrdered, hf, hany]  -- the owner arm still says yes

-- Reading the node arm first and then the relations gives the same answer as
-- their unordered union: the order only affects cost.
theorem order_only_affects_cost (node : Grant) (rels : Relations) (p : Perm) :  -- theorem: order only affects cost
    -- The ordered check...
    (checkOrdered node rels p =  -- the ordered check
    -- ...equals the unordered union.
    checkUnion node rels p) := by  -- equals the union
  -- Split on whether the node arm says yes.
  by_cases hn : node p = true  -- split on the node arm
  -- A yes from the node arm: both say yes and stop.
  · simp [checkOrdered, checkUnion, hn]  -- the node arm says yes
  -- A refusal from the node arm: both fall through to the relations.
  · have hf : node p = false := by simpa using hn  -- the node arm refuses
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
  -- Split on what the permission at the node object answers.
  by_cases h : nodeAt fixedParent p = true  -- split on the node object answer
  -- It answers yes: both roads stop at the parent and say yes.
  · simp [tupleToUserset, anyParent, checkOrdered, fixedParent, h]  -- it says yes
  -- It answers no: both roads fall through to the collection arm.
  · have hf : nodeAt fixedParent p = false := by simpa using h  -- it says no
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

-- Close the namespace.
end NacCollectionScope  -- close the namespace
