/-!
`MemoryZanzibarStore` replaces a flat map of relationships with a nested index:
  policy -> resource -> object_id -> ObjectNode -> relation -> RelationBucket.
Each `RelationBucket` partitions subjects by variant (`Entity`, `Wildcard`,
`TypedWildcard`, `EntitySet`). Deleting the last tuple in a bucket prunes the
empty `RelationBucket` from its `ObjectNode`, and deleting the last bucket in
an `ObjectNode` prunes the empty `ObjectNode` from its resource's `ObjectMap`.

This file proves two things about the indexed representation:
1. **Pruning invariant (`WellFormed`)**: starting from an empty store, every
   `store`, `delete`, `deleteObject`, and `deletePolicy` leaves no empty
   `RelationBucket` inside any `ObjectNode` and no empty `ObjectNode` inside
   any `ObjectMap`.
2. **Exact semantic equivalence with the flat set of relationships**:
   - `has` matches the flat set after every `store`, `delete`, `deleteObject`,
     and `deletePolicy`;
   - `delete` returns `true` if and only if the tuple was present;
   - `checkDirect` returns `true` if and only if the actor has a direct `Entity`
     tuple, a `Wildcard`, or any `TypedWildcard` (and never for `EntitySet` alone);
   - `getSubjects` returns every subject present in the bucket and no others;
   - `getTargets` returns the `ObjectRef` of every `EntitySet` in the bucket and
     ignores all other subject variants.

Rust owners:
  crates/building-blocks/zanzibar/src/store/memory.rs
    RelationBucket, ObjectNode, MemoryZanzibarStore::store_relationship,
    MemoryZanzibarStore::delete_relationship,
    MemoryZanzibarStore::has_relationship,
    MemoryZanzibarStore::check_permission_direct,
    MemoryZanzibarStore::get_relation_subjects,
    MemoryZanzibarStore::get_relation_targets,
    MemoryZanzibarStore::delete_object_relationships,
    MemoryZanzibarStore::delete_policy.
-/

namespace MemoryZanzibarIndex

-- Plain string identifiers mirror the Rust keys (`policy_id`, `resource`,
-- `object_id`, `relation`, and `Did`).
abbrev PolicyId := String
abbrev Resource := String
abbrev ObjectId := String
abbrev Relation := String
abbrev Did := String

-- Mirrors `zanzibar::types::ObjectRef`.
structure ObjectRef where
  resource : Resource
  objectId : ObjectId
deriving DecidableEq

-- Mirrors all four variants of `zanzibar::types::Subject`.
inductive Subject where
  | entity (did : Did)
  | entitySet (resource : Resource) (objectId : ObjectId) (relation : Relation)
  | typedWildcard (resource : Resource)
  | wildcard
deriving DecidableEq

-- Mirrors `zanzibar::types::Relationship` scoped to a policy.
structure Tuple where
  policy : PolicyId
  resource : Resource
  objectId : ObjectId
  relation : Relation
  subject : Subject
deriving DecidableEq

-- Small association-list helper representing one level of `HopscotchMap<String, V>`.
abbrev Assoc (K V : Type) := List (K × V)

-- Look up a key in an association list.
def assocGet [DecidableEq K] (m : Assoc K V) (k : K) : Option V :=
  match m with
  | [] => none
  | (k', v) :: rest => if k' = k then some v else assocGet rest k

-- Insert or replace a key in an association list, keeping keys unique.
def assocSet [DecidableEq K] (m : Assoc K V) (k : K) (v : V) : Assoc K V :=
  match m with
  | [] => [(k, v)]
  | (k', v') :: rest =>
    if k' = k then (k, v) :: rest else (k', v') :: assocSet rest k v

-- Remove every binding of `k` from an association list.
def assocRemove [DecidableEq K] (m : Assoc K V) (k : K) : Assoc K V :=
  match m with
  | [] => []
  | (k', v') :: rest =>
    if k' = k then assocRemove rest k else (k', v') :: assocRemove rest k

-- Looking up the key just set always returns the stored value.
theorem assocGet_set_same [DecidableEq K] (m : Assoc K V) (k : K) (v : V) :
    assocGet (assocSet m k v) k = some v := by
  induction m with
  | nil => simp [assocSet, assocGet]
  | cons hd tl ih =>
    rcases hd with ⟨k', v'⟩
    by_cases h : k' = k
    · simp [assocSet, assocGet, h]
    · simp [assocSet, assocGet, h, ih]

-- Looking up any other key after `assocSet` is unchanged.
theorem assocGet_set_ne [DecidableEq K] (m : Assoc K V) {k k2 : K} (v : V) (hne : k ≠ k2) :
    assocGet (assocSet m k v) k2 = assocGet m k2 := by
  induction m with
  | nil => simp [assocSet, assocGet, hne]
  | cons hd tl ih =>
    rcases hd with ⟨k', v'⟩
    by_cases h1 : k' = k
    · subst h1
      simp [assocSet, assocGet, hne]
    · by_cases h2 : k' = k2
      · subst h2
        simp [assocSet, assocGet, Ne.symm hne]
      · simp [assocSet, assocGet, h1, h2, ih]

-- Looking up a removed key always returns `none`.
theorem assocGet_remove_same [DecidableEq K] (m : Assoc K V) (k : K) :
    assocGet (assocRemove m k) k = none := by
  induction m with
  | nil => simp [assocRemove, assocGet]
  | cons hd tl ih =>
    rcases hd with ⟨k', v'⟩
    by_cases h : k' = k
    · simp [assocRemove, h, ih]
    · simp [assocRemove, assocGet, h, ih]

-- Looking up any other key after `assocRemove` is unchanged.
theorem assocGet_remove_ne [DecidableEq K] (m : Assoc K V) {k k2 : K} (hne : k ≠ k2) :
    assocGet (assocRemove m k) k2 = assocGet m k2 := by
  induction m with
  | nil => simp [assocRemove, assocGet]
  | cons hd tl ih =>
    rcases hd with ⟨k', v'⟩
    by_cases h1 : k' = k
    · subst h1
      simp [assocRemove, assocGet, hne, ih]
    · by_cases h2 : k' = k2
      · subst h2
        simp [assocRemove, assocGet, Ne.symm hne]
      · simp [assocRemove, assocGet, h1, h2, ih]

-- Insert an element into a deduplicated list (representing a `HopscotchMap<K, ()>` set).
def setInsert [DecidableEq α] (xs : List α) (x : α) : List α :=
  if x ∈ xs then xs else x :: xs

-- Remove all occurrences of `x` from a set list.
def setRemove [DecidableEq α] (xs : List α) (x : α) : List α :=
  xs.filter (fun y => decide (y ≠ x))

-- `setInsert` adds `x` and keeps all existing elements.
theorem mem_setInsert [DecidableEq α] (xs : List α) (x y : α) :
    y ∈ setInsert xs x ↔ y = x ∨ y ∈ xs := by
  unfold setInsert
  split
  · rename_i hx
    constructor
    · intro hy; exact Or.inr hy
    · intro h
      rcases h with rfl | hy
      · exact hx
      · exact hy
  · simp

-- `setRemove` removes `x` and keeps every other element.
theorem mem_setRemove [DecidableEq α] (xs : List α) (x y : α) :
    y ∈ setRemove xs x ↔ y ∈ xs ∧ y ≠ x := by
  simp [setRemove]

-- Mirrors `RelationBucket` in `memory.rs`: one set per non-wildcard variant
-- plus a boolean for `Subject::Wildcard`.
structure RelationBucket where
  entities : List Did
  wildcard : Bool
  typedWildcards : List Resource
  entitySets : List (Resource × ObjectId × Relation)

-- Empty bucket with no stored subjects.
def RelationBucket.empty : RelationBucket :=
  { entities := [], wildcard := false, typedWildcards := [], entitySets := [] }

-- Whether a bucket holds zero subjects (matching `SealedCount` hitting `1 -> SEALED`).
def RelationBucket.isEmpty (b : RelationBucket) : Bool :=
  b.entities.isEmpty && !b.wildcard && b.typedWildcards.isEmpty && b.entitySets.isEmpty

-- Membership of a `Subject` inside a single `RelationBucket`.
def RelationBucket.has (b : RelationBucket) : Subject → Bool
  | .entity d => decide (d ∈ b.entities)
  | .wildcard => b.wildcard
  | .typedWildcard r => decide (r ∈ b.typedWildcards)
  | .entitySet r o rel => decide ((r, o, rel) ∈ b.entitySets)

-- Insert one `Subject` into a `RelationBucket`.
def RelationBucket.insert (b : RelationBucket) : Subject → RelationBucket
  | .entity d => { b with entities := setInsert b.entities d }
  | .wildcard => { b with wildcard := true }
  | .typedWildcard r => { b with typedWildcards := setInsert b.typedWildcards r }
  | .entitySet r o rel => { b with entitySets := setInsert b.entitySets (r, o, rel) }

-- Delete one `Subject` from a `RelationBucket`, returning `(updated, wasPresent)`.
def RelationBucket.remove (b : RelationBucket) (s : Subject) : RelationBucket × Bool :=
  let existed := b.has s
  let updated := match s with
    | .entity d => { b with entities := setRemove b.entities d }
    | .wildcard => { b with wildcard := false }
    | .typedWildcard r => { b with typedWildcards := setRemove b.typedWildcards r }
    | .entitySet r o rel => { b with entitySets := setRemove b.entitySets (r, o, rel) }
  (updated, existed)

-- Mirrors `MemoryZanzibarStore::check_permission_direct` on a bucket.
def RelationBucket.checkDirect (b : RelationBucket) (actor : Did) : Bool :=
  decide (actor ∈ b.entities) || b.wildcard || !b.typedWildcards.isEmpty

-- Mirrors `MemoryZanzibarStore::get_relation_subjects` on a bucket
-- (wildcards, typed wildcards, entity sets, then direct entities).
def RelationBucket.subjects (b : RelationBucket) : List Subject :=
  (if b.wildcard then [.wildcard] else [])
    ++ b.typedWildcards.map Subject.typedWildcard
    ++ b.entitySets.map (fun ⟨r, o, rel⟩ => Subject.entitySet r o rel)
    ++ b.entities.map Subject.entity

-- Mirrors `MemoryZanzibarStore::get_relation_targets` on a bucket (iterates only `entitySets`).
def RelationBucket.targets (b : RelationBucket) : List ObjectRef :=
  b.entitySets.map (fun ⟨r, o, _⟩ => { resource := r, objectId := o })

-- An empty bucket holds no subject.
theorem RelationBucket.isEmpty_iff_no_has (b : RelationBucket) :
    b.isEmpty = true ↔ ∀ s, b.has s = false := by
  rcases b with ⟨es, wc, tw, ess⟩
  constructor
  · intro h s
    simp [RelationBucket.isEmpty, Bool.and_eq_true] at h
    rcases h with ⟨⟨⟨he, hwc⟩, htw⟩, hess⟩
    cases es <;> simp at he
    cases tw <;> simp at htw
    cases ess <;> simp at hess
    cases s <;> simp [RelationBucket.has, hwc]
  · intro hall
    have hwc : wc = false := hall .wildcard
    have he : es = [] := by
      cases es with
      | nil => rfl
      | cons d _ =>
        have h := hall (.entity d)
        simp [RelationBucket.has] at h
    have htw : tw = [] := by
      cases tw with
      | nil => rfl
      | cons r _ =>
        have h := hall (.typedWildcard r)
        simp [RelationBucket.has] at h
    have hess : ess = [] := by
      cases ess with
      | nil => rfl
      | cons x _ =>
        rcases x with ⟨r, o, rel⟩
        have h := hall (.entitySet r o rel)
        simp [RelationBucket.has] at h
    simp [RelationBucket.isEmpty, hwc, he, htw, hess]

-- Inserting any subject into a bucket makes that bucket non-empty.
theorem RelationBucket.insert_nonempty (b : RelationBucket) (s : Subject) :
    (b.insert s).isEmpty = false := by
  cases s with
  | entity d =>
    have hmem : d ∈ setInsert b.entities d := (mem_setInsert b.entities d d).2 (Or.inl rfl)
    cases h : setInsert b.entities d with
    | nil => rw [h] at hmem; cases hmem
    | cons _ _ => simp [RelationBucket.insert, RelationBucket.isEmpty, h]
  | wildcard =>
    simp [RelationBucket.insert, RelationBucket.isEmpty]
  | typedWildcard r =>
    have hmem : r ∈ setInsert b.typedWildcards r :=
      (mem_setInsert b.typedWildcards r r).2 (Or.inl rfl)
    cases h : setInsert b.typedWildcards r with
    | nil => rw [h] at hmem; cases hmem
    | cons _ _ => simp [RelationBucket.insert, RelationBucket.isEmpty, h]
  | entitySet r o rel =>
    have hmem : (r, o, rel) ∈ setInsert b.entitySets (r, o, rel) :=
      (mem_setInsert b.entitySets (r, o, rel) (r, o, rel)).2 (Or.inl rfl)
    cases h : setInsert b.entitySets (r, o, rel) with
    | nil => rw [h] at hmem; cases hmem
    | cons _ _ => simp [RelationBucket.insert, RelationBucket.isEmpty, h]

-- Bucket membership after `insert` matches set insertion.
theorem RelationBucket.has_insert (b : RelationBucket) (s s2 : Subject) :
    (b.insert s).has s2 = (decide (s2 = s) || b.has s2) := by
  cases s <;> cases s2 <;> simp [RelationBucket.insert, RelationBucket.has, mem_setInsert]

-- Bucket membership after `remove` matches set deletion.
theorem RelationBucket.has_remove (b : RelationBucket) (s s2 : Subject) :
    (b.remove s).1.has s2 = (decide (s2 ≠ s) && b.has s2) := by
  cases s with
  | entity d =>
    cases s2 with
    | entity d2 =>
      by_cases h : d2 = d <;> simp [RelationBucket.remove, RelationBucket.has, mem_setRemove, h]
    | wildcard | typedWildcard _ | entitySet _ _ _ =>
      simp [RelationBucket.remove, RelationBucket.has]
  | wildcard =>
    cases s2 with
    | wildcard => simp [RelationBucket.remove, RelationBucket.has]
    | entity _ | typedWildcard _ | entitySet _ _ _ =>
      simp [RelationBucket.remove, RelationBucket.has]
  | typedWildcard r =>
    cases s2 with
    | typedWildcard r2 =>
      by_cases h : r2 = r <;> simp [RelationBucket.remove, RelationBucket.has, mem_setRemove, h]
    | entity _ | wildcard | entitySet _ _ _ =>
      simp [RelationBucket.remove, RelationBucket.has]
  | entitySet r o rel =>
    cases s2 with
    | entitySet r2 o2 rel2 =>
      by_cases h : (r2, o2, rel2) = (r, o, rel)
      · rcases h with ⟨rfl, rfl, rfl⟩
        simp [RelationBucket.remove, RelationBucket.has, mem_setRemove]
      · have hne : Subject.entitySet r2 o2 rel2 ≠ Subject.entitySet r o rel := by
          intro heq; cases heq; exact h rfl
        simp [RelationBucket.remove, RelationBucket.has, mem_setRemove, h, hne]
    | entity _ | wildcard | typedWildcard _ =>
      simp [RelationBucket.remove, RelationBucket.has]

-- Direct permission check on a bucket is equivalent to having the entity,
-- wildcard, or any typed wildcard (and never fires for entity sets alone).
theorem RelationBucket.checkDirect_iff (b : RelationBucket) (actor : Did) :
    b.checkDirect actor = true ↔
      b.has (.entity actor) = true
      ∨ b.has .wildcard = true
      ∨ ∃ r, b.has (.typedWildcard r) = true := by
  rcases b with ⟨es, wc, tw, ess⟩
  simp only [RelationBucket.checkDirect, RelationBucket.has, Bool.or_eq_true, decide_eq_true_eq]
  constructor
  · intro h
    rcases h with (he | hwc) | htw
    · exact Or.inl he
    · exact Or.inr (Or.inl hwc)
    · cases tw with
      | nil => simp at htw
      | cons r tail => exact Or.inr (Or.inr ⟨r, List.mem_cons_self r tail⟩)
  · intro h
    rcases h with he | hwc | ⟨r, hr⟩
    · exact Or.inl (Or.inl he)
    · exact Or.inl (Or.inr hwc)
    · cases tw with
      | nil => cases hr
      | cons _ _ => exact Or.inr (by simp)

-- `RelationBucket.subjects` contains a subject if and only if `has` returns `true`.
theorem RelationBucket.mem_subjects_iff (b : RelationBucket) (s : Subject) :
    s ∈ b.subjects ↔ b.has s = true := by
  rcases b with ⟨es, wc, tw, ess⟩
  cases s with
  | entity d =>
    cases wc <;> simp [RelationBucket.subjects, RelationBucket.has]
  | wildcard =>
    cases wc <;> simp [RelationBucket.subjects, RelationBucket.has]
  | typedWildcard r =>
    cases wc <;> simp [RelationBucket.subjects, RelationBucket.has]
  | entitySet r o rel =>
    cases wc <;> simp [RelationBucket.subjects, RelationBucket.has]
    all_goals
      (constructor
       · rintro ⟨a, a1, b1, hmem, rfl, rfl, rfl⟩; exact hmem
       · intro hmem; exact ⟨r, o, rel, hmem, rfl, rfl, rfl⟩)

-- `RelationBucket.targets` contains `target` iff some `EntitySet` in the bucket points to it.
theorem RelationBucket.mem_targets_iff (b : RelationBucket) (target : ObjectRef) :
    target ∈ b.targets ↔ ∃ rel, b.has (.entitySet target.resource target.objectId rel) = true := by
  rcases b with ⟨es, wc, tw, ess⟩
  rcases target with ⟨tr, to⟩
  simp only [RelationBucket.targets, RelationBucket.has, List.mem_map, decide_eq_true_eq]
  constructor
  · rintro ⟨⟨r, o, rel⟩, hmem, heq⟩
    cases heq
    exact ⟨rel, hmem⟩
  · rintro ⟨rel, hmem⟩
    exact ⟨(tr, to, rel), hmem, rfl⟩

-- Nested maps mirroring `MemoryZanzibarStore`:
-- `RelationMap`: relation -> RelationBucket
-- `ObjectMap`:   object_id -> RelationMap (i.e. ObjectNode)
-- `ResourceMap`: resource -> ObjectMap
-- `IndexedStore`: policy_id -> ResourceMap
abbrev RelationMap := Assoc Relation RelationBucket
abbrev ObjectMap := Assoc ObjectId RelationMap
abbrev ResourceMap := Assoc Resource ObjectMap
abbrev IndexedStore := Assoc PolicyId ResourceMap

-- Empty indexed store.
def IndexedStore.empty : IndexedStore := []

-- Look up a `RelationBucket` in the 4-level hierarchy.
def IndexedStore.getBucket (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (rel : Relation) : Option RelationBucket :=
  match assocGet st p with
  | none => none
  | some resources =>
    match assocGet resources r with
    | none => none
    | some objects =>
      match assocGet objects o with
      | none => none
      | some relations => assocGet relations rel

-- Mirrors `MemoryZanzibarStore::has_relationship`.
def IndexedStore.has (st : IndexedStore) (t : Tuple) : Bool :=
  match st.getBucket t.policy t.resource t.objectId t.relation with
  | none => false
  | some b => b.has t.subject

-- Mirrors `MemoryZanzibarStore::check_permission_direct`.
def IndexedStore.checkDirect (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (rel : Relation) (actor : Did) : Bool :=
  match st.getBucket p r o rel with
  | none => false
  | some b => b.checkDirect actor

-- Mirrors `MemoryZanzibarStore::get_relation_subjects`.
def IndexedStore.getSubjects (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (rel : Relation) : List Subject :=
  match st.getBucket p r o rel with
  | none => []
  | some b => b.subjects

-- Mirrors `MemoryZanzibarStore::get_relation_targets`.
def IndexedStore.getTargets (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (rel : Relation) : List ObjectRef :=
  match st.getBucket p r o rel with
  | none => []
  | some b => b.targets

-- Mirrors `MemoryZanzibarStore::store_relationship`.
def IndexedStore.store (st : IndexedStore) (t : Tuple) : IndexedStore :=
  let resources := (assocGet st t.policy).getD []
  let objects := (assocGet resources t.resource).getD []
  let relations := (assocGet objects t.objectId).getD []
  let bucket := (assocGet relations t.relation).getD RelationBucket.empty
  let relations' := assocSet relations t.relation (bucket.insert t.subject)
  let objects' := assocSet objects t.objectId relations'
  let resources' := assocSet resources t.resource objects'
  assocSet st t.policy resources'

-- Mirrors `MemoryZanzibarStore::delete_relationship` with empty-bucket and
-- empty-object pruning (`release_bucket`).
def IndexedStore.delete (st : IndexedStore) (t : Tuple) : IndexedStore × Bool :=
  match assocGet st t.policy with
  | none => (st, false)
  | some resources =>
    match assocGet resources t.resource with
    | none => (st, false)
    | some objects =>
      match assocGet objects t.objectId with
      | none => (st, false)
      | some relations =>
        match assocGet relations t.relation with
        | none => (st, false)
        | some bucket =>
          let (bucket', removed) := bucket.remove t.subject
          if !removed then
            (st, false)
          else
            let relations' :=
              if bucket'.isEmpty then assocRemove relations t.relation
              else assocSet relations t.relation bucket'
            let objects' :=
              if relations'.isEmpty then assocRemove objects t.objectId
              else assocSet objects t.objectId relations'
            let resources' := assocSet resources t.resource objects'
            (assocSet st t.policy resources', true)

-- Mirrors `MemoryZanzibarStore::delete_object_relationships`.
def IndexedStore.deleteObject (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) : IndexedStore :=
  match assocGet st p with
  | none => st
  | some resources =>
    match assocGet resources r with
    | none => st
    | some objects =>
      let resources' := assocSet resources r (assocRemove objects o)
      assocSet st p resources'

-- Mirrors `MemoryZanzibarStore::delete_policy`: removes the policy's
-- relationship tree if and only if the policy record itself existed and was removed.
def IndexedStore.deletePolicy (st : IndexedStore) (policyExisted : Bool) (p : PolicyId) :
    IndexedStore :=
  if policyExisted then assocRemove st p else st

-- Structural pruning invariant:
-- Every reachable `RelationMap` (`ObjectNode`) is non-empty, and every reachable
-- `RelationBucket` is non-empty.
def WellFormed (st : IndexedStore) : Prop :=
  ∀ p resources, assocGet st p = some resources →
  ∀ r objects, assocGet resources r = some objects →
  ∀ o relations, assocGet objects o = some relations →
    relations.isEmpty = false ∧
    ∀ rel bucket, assocGet relations rel = some bucket → bucket.isEmpty = false

-- Helper: `assocSet` never yields an empty list.
theorem assocSet_nonempty [DecidableEq K] (m : Assoc K V) (k : K) (v : V) :
    (assocSet m k v).isEmpty = false := by
  cases m with
  | nil => rfl
  | cons hd tl =>
    rcases hd with ⟨k', v'⟩
    by_cases h : k' = k <;> simp [assocSet, h]

-- Helper: any key present after `assocRemove` was also present before it.
theorem assocGet_remove_some [DecidableEq K] (m : Assoc K V) (k k2 : K) (v : V)
    (h : assocGet (assocRemove m k) k2 = some v) : assocGet m k2 = some v := by
  by_cases hEq : k = k2
  · subst hEq
    rw [assocGet_remove_same] at h
    cases h
  · rwa [assocGet_remove_ne m hEq] at h

-- The empty store satisfies `WellFormed`.
theorem wellFormed_empty : WellFormed IndexedStore.empty := by
  intro p resources hp
  simp [IndexedStore.empty, assocGet] at hp

-- `store` preserves `WellFormed`: no empty object maps or empty buckets are created.
theorem store_preserves_wellFormed (st : IndexedStore) (t : Tuple) (hwf : WellFormed st) :
    WellFormed (st.store t) := by
  intro p resources hp r objects hr o relations ho
  unfold IndexedStore.store at hp
  by_cases hpEq : t.policy = p
  · subst hpEq
    rw [assocGet_set_same] at hp
    cases hp
    by_cases hrEq : t.resource = r
    · subst hrEq
      rw [assocGet_set_same] at hr
      cases hr
      by_cases hoEq : t.objectId = o
      · subst hoEq
        rw [assocGet_set_same] at ho
        cases ho
        refine ⟨assocSet_nonempty _ _ _, ?_⟩
        intro rel bucket hrel
        by_cases hrelEq : t.relation = rel
        · subst hrelEq
          rw [assocGet_set_same] at hrel
          cases hrel
          exact RelationBucket.insert_nonempty _ _
        · rw [assocGet_set_ne _ _ hrelEq] at hrel
          cases hsp : assocGet st t.policy with
          | none => simp [hsp, assocGet] at hrel
          | some res0 =>
            cases hsr : assocGet res0 t.resource with
            | none => simp [hsp, hsr, assocGet] at hrel
            | some obj0 =>
              cases hso : assocGet obj0 t.objectId with
              | none => simp [hsp, hsr, hso, assocGet] at hrel
              | some rel0 =>
                simp [hsp, hsr, hso] at hrel
                exact (hwf _ _ hsp _ _ hsr _ _ hso).2 _ _ hrel
      · rw [assocGet_set_ne _ _ hoEq] at ho
        cases hsp : assocGet st t.policy with
        | none => simp [hsp, assocGet] at ho
        | some res0 =>
          cases hsr : assocGet res0 t.resource with
          | none => simp [hsp, hsr, assocGet] at ho
          | some obj0 =>
            simp [hsp, hsr] at ho
            exact hwf _ _ hsp _ _ hsr _ _ ho
    · rw [assocGet_set_ne _ _ hrEq] at hr
      cases hsp : assocGet st t.policy with
      | none => simp [hsp, assocGet] at hr
      | some res0 =>
        simp [hsp] at hr
        exact hwf _ _ hsp _ _ hr _ _ ho
  · rw [assocGet_set_ne _ _ hpEq] at hp
    exact hwf _ _ hp _ _ hr _ _ ho

-- `delete` preserves `WellFormed`: deleting the last tuple prunes its empty
-- `RelationBucket`, and deleting the last bucket prunes its empty `ObjectNode`.
theorem delete_preserves_wellFormed (st : IndexedStore) (t : Tuple) (hwf : WellFormed st) :
    WellFormed (st.delete t).1 := by
  unfold IndexedStore.delete
  cases hsp : assocGet st t.policy with
  | none => exact hwf
  | some res0 =>
    dsimp only
    cases hsr : assocGet res0 t.resource with
    | none => exact hwf
    | some obj0 =>
      dsimp only
      cases hso : assocGet obj0 t.objectId with
      | none => exact hwf
      | some rel0 =>
        dsimp only
        cases hsb : assocGet rel0 t.relation with
        | none => exact hwf
        | some b0 =>
          dsimp only
          by_cases hrem : (b0.remove t.subject).2 = false
          · simp [hrem, hwf]
          · have hremT : (b0.remove t.subject).2 = true := by
              cases h : (b0.remove t.subject).2 <;> simp_all
            simp only [hremT, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
            intro p resources hp r objects hr o relations ho
            by_cases hpEq : t.policy = p
            · subst hpEq
              rw [assocGet_set_same] at hp; cases hp
              by_cases hrEq : t.resource = r
              · subst hrEq
                rw [assocGet_set_same] at hr; cases hr
                let rel1 : RelationMap :=
                  if (b0.remove t.subject).1.isEmpty then assocRemove rel0 t.relation
                  else assocSet rel0 t.relation (b0.remove t.subject).1
                have hrel1Eq :
                    (if (b0.remove t.subject).1.isEmpty then assocRemove rel0 t.relation
                     else assocSet rel0 t.relation (b0.remove t.subject).1) = rel1 := rfl
                rw [hrel1Eq] at ho
                by_cases hrel1Empty : rel1.isEmpty = true
                · simp only [hrel1Empty, ↓reduceIte] at ho
                  exact hwf _ _ hsp _ _ hsr _ _ (assocGet_remove_some _ _ _ _ ho)
                · simp only [if_neg hrel1Empty] at ho
                  by_cases hoEq : t.objectId = o
                  · subst hoEq
                    rw [assocGet_set_same] at ho
                    have hrelIs : rel1 = relations := Option.some.inj ho
                    rw [← hrelIs]
                    refine ⟨Bool.eq_false_iff.mpr hrel1Empty, ?_⟩
                    intro rel bucket hrel
                    dsimp only [rel1] at hrel
                    by_cases hbEmpty : (b0.remove t.subject).1.isEmpty = true
                    · simp only [if_pos hbEmpty] at hrel
                      exact (hwf _ _ hsp _ _ hsr _ _ hso).2 _ _
                        (assocGet_remove_some _ _ _ _ hrel)
                    · simp only [if_neg hbEmpty] at hrel
                      by_cases hrelEq : t.relation = rel
                      · subst hrelEq
                        rw [assocGet_set_same] at hrel; cases hrel
                        exact Bool.eq_false_iff.mpr hbEmpty
                      · rw [assocGet_set_ne _ _ hrelEq] at hrel
                        exact (hwf _ _ hsp _ _ hsr _ _ hso).2 _ _ hrel
                  · rw [assocGet_set_ne _ _ hoEq] at ho
                    exact hwf _ _ hsp _ _ hsr _ _ ho
              · rw [assocGet_set_ne _ _ hrEq] at hr
                exact hwf _ _ hsp _ _ hr _ _ ho
            · rw [assocGet_set_ne _ _ hpEq] at hp
              exact hwf _ _ hp _ _ hr _ _ ho

-- `deleteObject` preserves `WellFormed`.
theorem deleteObject_preserves_wellFormed (st : IndexedStore) (p0 : PolicyId)
    (r0 : Resource) (o0 : ObjectId) (hwf : WellFormed st) :
    WellFormed (st.deleteObject p0 r0 o0) := by
  unfold IndexedStore.deleteObject
  cases hsp : assocGet st p0 with
  | none => exact hwf
  | some res0 =>
    dsimp only
    cases hsr : assocGet res0 r0 with
    | none => exact hwf
    | some obj0 =>
      dsimp only
      intro p resources hp r objects hr o relations ho
      by_cases hpEq : p0 = p
      · subst hpEq
        rw [assocGet_set_same] at hp; cases hp
        by_cases hrEq : r0 = r
        · subst hrEq
          rw [assocGet_set_same] at hr; cases hr
          exact hwf _ _ hsp _ _ hsr _ _ (assocGet_remove_some _ _ _ _ ho)
        · rw [assocGet_set_ne _ _ hrEq] at hr
          exact hwf _ _ hsp _ _ hr _ _ ho
      · rw [assocGet_set_ne _ _ hpEq] at hp
        exact hwf _ _ hp _ _ hr _ _ ho

-- `deletePolicy` preserves `WellFormed` whether or not the policy existed.
theorem deletePolicy_preserves_wellFormed (st : IndexedStore) (policyExisted : Bool)
    (p0 : PolicyId) (hwf : WellFormed st) :
    WellFormed (st.deletePolicy policyExisted p0) := by
  cases policyExisted with
  | false => exact hwf
  | true =>
    intro p resources hp r objects hr o relations ho
    exact hwf _ _ (assocGet_remove_some _ _ _ _ hp) _ _ hr _ _ ho

-- `has` after `store` matches flat set insertion.
theorem has_store (st : IndexedStore) (t t2 : Tuple) :
    (st.store t).has t2 = (decide (t2 = t) || st.has t2) := by
  rcases t with ⟨p, r, o, rel, s⟩
  rcases t2 with ⟨p2, r2, o2, rel2, s2⟩
  unfold IndexedStore.has IndexedStore.getBucket IndexedStore.store
  dsimp only
  by_cases hp : p = p2
  · subst hp
    rw [assocGet_set_same]
    dsimp only
    by_cases hr : r = r2
    · subst hr
      rw [assocGet_set_same]
      dsimp only
      by_cases ho : o = o2
      · subst ho
        rw [assocGet_set_same]
        dsimp only
        by_cases hrel : rel = rel2
        · subst hrel
          rw [assocGet_set_same]
          dsimp only
          have hEmpty : (RelationBucket.empty.insert s).has s2 = decide (s2 = s) := by
            rw [RelationBucket.has_insert]
            cases s2 <;> simp [RelationBucket.empty, RelationBucket.has]
          cases hsp : assocGet st p with
          | none =>
            simp [hsp, assocGet, hEmpty]
          | some res0 =>
            cases hsr : assocGet res0 r with
            | none =>
              simp [hsp, hsr, assocGet, hEmpty]
            | some obj0 =>
              cases hso : assocGet obj0 o with
              | none =>
                simp [hsp, hsr, hso, assocGet, hEmpty]
              | some rel0 =>
                cases hsb : assocGet rel0 rel with
                | none =>
                  simp [hsp, hsr, hso, hsb, hEmpty]
                | some b0 =>
                  simp [hsp, hsr, hso, hsb, RelationBucket.has_insert]
        · rw [assocGet_set_ne _ _ hrel]
          have hne : Tuple.mk p r o rel2 s2 ≠ Tuple.mk p r o rel s := by
            intro heq; cases heq; exact hrel rfl
          simp only [hne, decide_false, Bool.false_or]
          cases hsp : assocGet st p with
          | none => simp [hsp, assocGet]
          | some res0 =>
            cases hsr : assocGet res0 r with
            | none => simp [hsp, hsr, assocGet]
            | some obj0 =>
              cases hso : assocGet obj0 o <;> simp [hsp, hsr, hso, assocGet]
      · rw [assocGet_set_ne _ _ ho]
        have hne : Tuple.mk p r o2 rel2 s2 ≠ Tuple.mk p r o rel s := by
          intro heq; cases heq; exact ho rfl
        simp only [hne, decide_false, Bool.false_or]
        cases hsp : assocGet st p with
        | none => simp [hsp, assocGet]
        | some res0 =>
          cases hsr : assocGet res0 r <;> simp [hsp, hsr, assocGet]
    · rw [assocGet_set_ne _ _ hr]
      have hne : Tuple.mk p r2 o2 rel2 s2 ≠ Tuple.mk p r o rel s := by
        intro heq; cases heq; exact hr rfl
      simp only [hne, decide_false, Bool.false_or]
      cases hsp : assocGet st p <;> simp [hsp, assocGet]
  · rw [assocGet_set_ne _ _ hp]
    have hne : Tuple.mk p2 r2 o2 rel2 s2 ≠ Tuple.mk p r o rel s := by
      intro heq; cases heq; exact hp rfl
    simp [hne]

-- `delete` returns `true` if and only if the tuple was present in the store.
theorem delete_returns_iff_has (st : IndexedStore) (t : Tuple) :
    (st.delete t).2 = st.has t := by
  unfold IndexedStore.delete IndexedStore.has IndexedStore.getBucket
  cases hsp : assocGet st t.policy with
  | none => rfl
  | some res0 =>
    dsimp only
    cases hsr : assocGet res0 t.resource with
    | none => rfl
    | some obj0 =>
      dsimp only
      cases hso : assocGet obj0 t.objectId with
      | none => rfl
      | some rel0 =>
        dsimp only
        cases hsb : assocGet rel0 t.relation with
        | none => rfl
        | some b0 =>
          dsimp only [RelationBucket.remove]
          cases b0.has t.subject <;> rfl

-- `has` after `delete` (including empty-bucket & empty-object pruning)
-- matches flat set deletion.
theorem has_delete (st : IndexedStore) (t t2 : Tuple) :
    (st.delete t).1.has t2 = (decide (t2 ≠ t) && st.has t2) := by
  rcases t with ⟨p, r, o, rel, s⟩
  rcases t2 with ⟨p2, r2, o2, rel2, s2⟩
  unfold IndexedStore.delete IndexedStore.has IndexedStore.getBucket
  dsimp only
  cases hsp : assocGet st p with
  | none =>
    dsimp only
    by_cases hEq : Tuple.mk p2 r2 o2 rel2 s2 = Tuple.mk p r o rel s
    · cases hEq; simp [hsp]
    · simp [hEq]
  | some res0 =>
    dsimp only
    cases hsr : assocGet res0 r with
    | none =>
      dsimp only
      by_cases hEq : Tuple.mk p2 r2 o2 rel2 s2 = Tuple.mk p r o rel s
      · cases hEq; simp [hsp, hsr]
      · simp [hEq]
    | some obj0 =>
      dsimp only
      cases hso : assocGet obj0 o with
      | none =>
        dsimp only
        by_cases hEq : Tuple.mk p2 r2 o2 rel2 s2 = Tuple.mk p r o rel s
        · cases hEq; simp [hsp, hsr, hso]
        · simp [hEq]
      | some rel0 =>
        dsimp only
        cases hsb : assocGet rel0 rel with
        | none =>
          dsimp only
          by_cases hEq : Tuple.mk p2 r2 o2 rel2 s2 = Tuple.mk p r o rel s
          · cases hEq; simp [hsp, hsr, hso, hsb]
          · simp [hEq]
        | some b0 =>
          dsimp only
          by_cases hhas : (b0.remove s).2 = false
          · simp only [hhas, Bool.not_false, ↓reduceIte]
            by_cases hEq : Tuple.mk p2 r2 o2 rel2 s2 = Tuple.mk p r o rel s
            · cases hEq
              have hbf : b0.has s = false := hhas
              simp [hsp, hsr, hso, hsb, hbf]
            · simp [hEq]
          · have hhasT : (b0.remove s).2 = true := by
              cases h : (b0.remove s).2 <;> simp_all
            simp only [hhasT, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
            let b1 : RelationBucket := (b0.remove s).1
            let rel1 : RelationMap :=
              if b1.isEmpty then assocRemove rel0 rel else assocSet rel0 rel b1
            have hrel1Eq :
                (if (b0.remove s).1.isEmpty then assocRemove rel0 rel
                 else assocSet rel0 rel (b0.remove s).1) = rel1 := rfl
            by_cases hp : p = p2
            · subst hp
              rw [assocGet_set_same]
              dsimp only
              by_cases hr : r = r2
              · subst hr
                rw [assocGet_set_same]
                dsimp only
                rw [hrel1Eq]
                by_cases hrel1Empty : rel1.isEmpty = true
                · simp only [if_pos hrel1Empty]
                  by_cases ho : o = o2
                  · subst ho
                    rw [assocGet_remove_same]
                    dsimp only
                    by_cases hrel : rel = rel2
                    · subst hrel
                      by_cases hs : s2 = s
                      · subst hs; simp
                      · have hbEmpty : b1.isEmpty = true := by
                          cases hb : b1.isEmpty with
                          | true => rfl
                          | false =>
                            dsimp only [rel1] at hrel1Empty
                            simp only [hb, Bool.false_eq_true, ↓reduceIte] at hrel1Empty
                            rw [assocSet_nonempty] at hrel1Empty
                            cases hrel1Empty
                        have hno := (RelationBucket.isEmpty_iff_no_has b1).1 hbEmpty s2
                        dsimp only [b1] at hno
                        rw [RelationBucket.has_remove] at hno
                        simp [hs] at hno
                        simp [hsp, hsr, hso, hsb, hno]
                    · have habsent : assocGet rel0 rel2 = none := by
                        cases hb : b1.isEmpty with
                        | true =>
                          dsimp only [rel1] at hrel1Empty
                          simp only [hb, ↓reduceIte] at hrel1Empty
                          have hrem : assocRemove rel0 rel = [] :=
                            List.isEmpty_iff.mp hrel1Empty
                          have hget := assocGet_remove_ne rel0 hrel
                          rw [hrem] at hget
                          exact hget.symm
                        | false =>
                          dsimp only [rel1] at hrel1Empty
                          simp only [hb, Bool.false_eq_true, ↓reduceIte] at hrel1Empty
                          rw [assocSet_nonempty] at hrel1Empty
                          cases hrel1Empty
                      simp [hsp, hsr, hso, habsent]
                  · rw [assocGet_remove_ne _ ho]
                    have hne : Tuple.mk p r o2 rel2 s2 ≠ Tuple.mk p r o rel s := by
                      intro heq; cases heq; exact ho rfl
                    simp [hne, hsp, hsr]
                · simp only [if_neg hrel1Empty]
                  by_cases ho : o = o2
                  · subst ho
                    rw [assocGet_set_same]
                    dsimp only
                    dsimp only [rel1]
                    by_cases hbEmpty : b1.isEmpty = true
                    · simp only [if_pos hbEmpty]
                      by_cases hrel : rel = rel2
                      · subst hrel
                        rw [assocGet_remove_same]
                        dsimp only
                        by_cases hs : s2 = s
                        · subst hs; simp
                        · have hno := (RelationBucket.isEmpty_iff_no_has b1).1 hbEmpty s2
                          dsimp only [b1] at hno
                          rw [RelationBucket.has_remove] at hno
                          simp [hs] at hno
                          simp [hsp, hsr, hso, hsb, hno]
                      · rw [assocGet_remove_ne _ hrel]
                        have hne : Tuple.mk p r o rel2 s2 ≠ Tuple.mk p r o rel s := by
                          intro heq; cases heq; exact hrel rfl
                        simp [hne, hsp, hsr, hso]
                    · simp only [if_neg hbEmpty]
                      by_cases hrel : rel = rel2
                      · subst hrel
                        rw [assocGet_set_same]
                        dsimp only
                        have hrem := RelationBucket.has_remove b0 s s2
                        by_cases hs : s2 = s
                        · subst hs; simp [b1, hrem]
                        · simp [b1, hsp, hsr, hso, hsb, hs, hrem]
                      · rw [assocGet_set_ne _ _ hrel]
                        have hne : Tuple.mk p r o rel2 s2 ≠ Tuple.mk p r o rel s := by
                          intro heq; cases heq; exact hrel rfl
                        simp [hne, hsp, hsr, hso]
                  · rw [assocGet_set_ne _ _ ho]
                    have hne : Tuple.mk p r o2 rel2 s2 ≠ Tuple.mk p r o rel s := by
                      intro heq; cases heq; exact ho rfl
                    simp [hne, hsp, hsr]
              · rw [assocGet_set_ne _ _ hr]
                have hne : Tuple.mk p r2 o2 rel2 s2 ≠ Tuple.mk p r o rel s := by
                  intro heq; cases heq; exact hr rfl
                simp [hne, hsp]
            · rw [assocGet_set_ne _ _ hp]
              have hne : Tuple.mk p2 r2 o2 rel2 s2 ≠ Tuple.mk p r o rel s := by
                intro heq; cases heq; exact hp rfl
              simp [hne]

-- `deleteObject` removes every tuple on `(p, r, o)` and leaves all others untouched.
theorem has_deleteObject (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (t : Tuple) :
    (st.deleteObject p r o).has t =
      (decide (¬(t.policy = p ∧ t.resource = r ∧ t.objectId = o)) && st.has t) := by
  rcases t with ⟨p2, r2, o2, rel2, s2⟩
  unfold IndexedStore.deleteObject IndexedStore.has IndexedStore.getBucket
  dsimp only
  cases hsp : assocGet st p with
  | none =>
    dsimp only
    by_cases h : p2 = p ∧ r2 = r ∧ o2 = o
    · rcases h with ⟨rfl, rfl, rfl⟩; simp [hsp]
    · simp [h]
  | some res0 =>
    dsimp only
    cases hsr : assocGet res0 r with
    | none =>
      dsimp only
      by_cases h : p2 = p ∧ r2 = r ∧ o2 = o
      · rcases h with ⟨rfl, rfl, rfl⟩; simp [hsp, hsr]
      · simp [h]
    | some obj0 =>
      dsimp only
      by_cases hp : p = p2
      · subst hp
        rw [assocGet_set_same]
        dsimp only
        by_cases hr : r = r2
        · subst hr
          rw [assocGet_set_same]
          dsimp only
          by_cases ho : o = o2
          · subst ho
            rw [assocGet_remove_same]
            simp
          · rw [assocGet_remove_ne _ ho]
            have hne : o2 ≠ o := Ne.symm ho
            simp [hne, hsp, hsr]
        · rw [assocGet_set_ne _ _ hr]
          have hne : r2 ≠ r := Ne.symm hr
          simp [hne, hsp]
      · rw [assocGet_set_ne _ _ hp]
        have hne : p2 ≠ p := Ne.symm hp
        simp [hne]

-- `deletePolicy` removes every tuple on `p` iff the policy existed; otherwise it
-- leaves every tuple (including tuples stored under unregistered policy IDs) intact.
theorem has_deletePolicy (st : IndexedStore) (policyExisted : Bool) (p : PolicyId) (t : Tuple) :
    (st.deletePolicy policyExisted p).has t =
      ((!policyExisted || decide (t.policy ≠ p)) && st.has t) := by
  cases policyExisted with
  | false => simp [IndexedStore.deletePolicy]
  | true =>
    unfold IndexedStore.deletePolicy IndexedStore.has IndexedStore.getBucket
    simp only [↓reduceIte]
    by_cases hp : p = t.policy
    · subst hp
      rw [assocGet_remove_same]
      simp
    · rw [assocGet_remove_ne _ hp]
      have hne : t.policy ≠ p := Ne.symm hp
      simp [hne]

-- Store-level `checkDirect` matches the flat semantic specification.
theorem checkDirect_iff (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (rel : Relation) (actor : Did) :
    st.checkDirect p r o rel actor = true ↔
      st.has { policy := p, resource := r, objectId := o, relation := rel, subject := .entity actor } = true
      ∨ st.has { policy := p, resource := r, objectId := o, relation := rel, subject := .wildcard } = true
      ∨ ∃ res, st.has { policy := p, resource := r, objectId := o, relation := rel, subject := .typedWildcard res } = true := by
  simp only [IndexedStore.checkDirect, IndexedStore.has]
  cases st.getBucket p r o rel with
  | none => simp
  | some b => exact RelationBucket.checkDirect_iff b actor

-- Store-level `getSubjects` returns exactly the subjects stored for `(p, r, o, rel)`.
theorem mem_getSubjects_iff (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (rel : Relation) (s : Subject) :
    s ∈ st.getSubjects p r o rel ↔
      st.has { policy := p, resource := r, objectId := o, relation := rel, subject := s } = true := by
  simp only [IndexedStore.getSubjects, IndexedStore.has]
  cases st.getBucket p r o rel with
  | none => simp
  | some b => exact RelationBucket.mem_subjects_iff b s

-- Store-level `getTargets` returns the `ObjectRef` of every `EntitySet` stored for `(p, r, o, rel)`.
theorem mem_getTargets_iff (st : IndexedStore) (p : PolicyId) (r : Resource)
    (o : ObjectId) (rel : Relation) (target : ObjectRef) :
    target ∈ st.getTargets p r o rel ↔
      ∃ trel, st.has
        { policy := p, resource := r, objectId := o, relation := rel,
          subject := .entitySet target.resource target.objectId trel } = true := by
  simp only [IndexedStore.getTargets, IndexedStore.has]
  cases st.getBucket p r o rel with
  | none => simp
  | some b => exact RelationBucket.mem_targets_iff b target

end MemoryZanzibarIndex
