use async_trait::async_trait;
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use crate::did::Did;

use super::traits::ZanzibarStore;
use crate::error::Result;
use crate::types::{ObjectRef, Policy, Relationship, Subject};

type RelationMap = HopscotchMap<String, Arc<RelationBucket>, RandomState>;
type ObjectMap = HopscotchMap<String, Arc<ObjectNode>, RandomState>;
type ResourceMap = HopscotchMap<String, Arc<ObjectMap>, RandomState>;

const SEALED: usize = 1 << (usize::BITS - 1);

/// Lock-free count of live entries plus in-flight writers with a terminal
/// `SEALED` state. Transitioning `1 -> SEALED` atomically proves no live entry
/// or writer remains and blocks reuse while the node is unlinked from its
/// parent map via `Arc::ptr_eq`.
struct SealedCount(AtomicUsize);

impl SealedCount {
    fn new_acquired() -> Self {
        Self(AtomicUsize::new(1))
    }

    fn try_acquire(&self) -> bool {
        let mut current = self.0.load(Ordering::Acquire);
        loop {
            if current & SEALED != 0 {
                return false;
            }
            debug_assert!(current + 1 < SEALED, "SealedCount overflow");
            match self.0.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(observed) => current = observed,
            }
        }
    }

    /// Decrements the count by one. Returns `true` iff this call transitioned
    /// `1 -> SEALED`, granting exclusive ownership to unlink the node.
    fn release(&self) -> bool {
        let mut current = self.0.load(Ordering::Acquire);
        loop {
            debug_assert!(current & SEALED == 0 && current > 0, "unbalanced release");
            let next = if current == 1 { SEALED } else { current - 1 };
            match self
                .0
                .compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return next == SEALED,
                Err(observed) => current = observed,
            }
        }
    }
}

struct ObjectNode {
    relations: RelationMap,
    state: SealedCount,
}

impl ObjectNode {
    fn new_acquired() -> Self {
        Self {
            relations: new_map(),
            state: SealedCount::new_acquired(),
        }
    }
}

struct RelationBucket {
    entities: HopscotchMap<Did, (), RandomState>,
    wildcard: AtomicBool,
    typed_wildcards: HopscotchMap<String, (), RandomState>,
    entity_sets: HopscotchMap<Subject, (), RandomState>,
    // Monotonic presence flags set with Release before inserting into each map.
    // `HopscotchMap::is_empty()` reads a Relaxed counter incremented after entry
    // publication, so skipping a table walk on `is_empty()` could hide a newly
    // visible entry from a concurrent reader.
    has_entities: AtomicBool,
    has_typed_wildcards: AtomicBool,
    has_entity_sets: AtomicBool,
    state: SealedCount,
}

impl RelationBucket {
    fn new_acquired() -> Self {
        Self {
            entities: new_map(),
            wildcard: AtomicBool::new(false),
            typed_wildcards: new_map(),
            entity_sets: new_map(),
            has_entities: AtomicBool::new(false),
            has_typed_wildcards: AtomicBool::new(false),
            has_entity_sets: AtomicBool::new(false),
            state: SealedCount::new_acquired(),
        }
    }
}

#[inline]
fn mark_present(flag: &AtomicBool) {
    if !flag.load(Ordering::Acquire) {
        flag.store(true, Ordering::Release);
    }
}

fn new_map<K, V>() -> HopscotchMap<K, V, RandomState>
where
    K: 'static,
    V: 'static,
{
    HopscotchMap::with_hasher(RandomState::default())
}

fn get_or_create_map<V>(
    parent: &HopscotchMap<String, Arc<HopscotchMap<String, V, RandomState>>, RandomState>,
    key: &str,
) -> Arc<HopscotchMap<String, V, RandomState>>
where
    V: Clone + Send + Sync + 'static,
{
    if let Some(existing) = parent.get(key) {
        return existing;
    }
    parent.get_or_insert(key.to_string(), Arc::new(new_map()))
}

fn acquire_object_node(objects: &ObjectMap, object_id: &str) -> Arc<ObjectNode> {
    loop {
        if let Some(existing) = objects.get(object_id) {
            if existing.state.try_acquire() {
                return existing;
            }
            objects.remove_if(object_id, |current| Arc::ptr_eq(current, &existing));
            continue;
        }
        let fresh = Arc::new(ObjectNode::new_acquired());
        match objects.insert_if_absent(object_id.to_string(), Arc::clone(&fresh)) {
            None => return fresh,
            Some(existing) => {
                if existing.state.try_acquire() {
                    return existing;
                }
                objects.remove_if(object_id, |current| Arc::ptr_eq(current, &existing));
            }
        }
    }
}

fn acquire_relation_bucket(object_node: &Arc<ObjectNode>, relation: &str) -> Arc<RelationBucket> {
    // Caller holds one temporary pin on `object_node.state`.
    loop {
        if let Some(existing) = object_node.relations.get(relation) {
            if existing.state.try_acquire() {
                let sealed = object_node.state.release();
                debug_assert!(!sealed);
                return existing;
            }
            if object_node
                .relations
                .remove_if(relation, |current| Arc::ptr_eq(current, &existing))
                .is_some()
            {
                let sealed = object_node.state.release();
                debug_assert!(!sealed);
            }
            continue;
        }
        let fresh = Arc::new(RelationBucket::new_acquired());
        match object_node
            .relations
            .insert_if_absent(relation.to_string(), Arc::clone(&fresh))
        {
            None => return fresh,
            Some(existing) => {
                if existing.state.try_acquire() {
                    let sealed = object_node.state.release();
                    debug_assert!(!sealed);
                    return existing;
                }
                if object_node
                    .relations
                    .remove_if(relation, |current| Arc::ptr_eq(current, &existing))
                    .is_some()
                {
                    let sealed = object_node.state.release();
                    debug_assert!(!sealed);
                }
            }
        }
    }
}

fn release_bucket(
    objects: &ObjectMap,
    object_id: &str,
    object_node: &Arc<ObjectNode>,
    relation: &str,
    bucket: &Arc<RelationBucket>,
) {
    if bucket.state.release()
        && object_node
            .relations
            .remove_if(relation, |current| Arc::ptr_eq(current, bucket))
            .is_some()
        && object_node.state.release()
    {
        objects.remove_if(object_id, |current| Arc::ptr_eq(current, object_node));
    }
}

pub struct MemoryZanzibarStore {
    policies: HopscotchMap<String, Policy, RandomState>,
    relationships: HopscotchMap<String, Arc<ResourceMap>, RandomState>,
    policy_counter: AtomicU64,
}

impl MemoryZanzibarStore {
    pub fn new() -> Self {
        Self {
            policies: new_map(),
            relationships: new_map(),
            policy_counter: AtomicU64::new(0),
        }
    }

    fn get_bucket(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Option<Arc<RelationBucket>> {
        self.relationships
            .get(policy_id)?
            .get(resource)?
            .get(object_id)?
            .relations
            .get(relation)
    }

    fn acquire_bucket(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> (Arc<ObjectMap>, Arc<ObjectNode>, Arc<RelationBucket>) {
        let resources = get_or_create_map(&self.relationships, policy_id);
        let objects = get_or_create_map(&resources, resource);
        let object_node = acquire_object_node(&objects, object_id);
        let bucket = acquire_relation_bucket(&object_node, relation);
        (objects, object_node, bucket)
    }
}

impl Default for MemoryZanzibarStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ZanzibarStore for MemoryZanzibarStore {
    async fn store_policy(&self, policy: &Policy) -> Result<()> {
        self.policies.insert(policy.id.clone(), policy.clone());
        Ok(())
    }

    async fn replace_policy(&self, policy: &Policy) -> Result<bool> {
        // `HopscotchMap` is lock-free and offers no compare-and-swap, so a
        // `delete_policy` racing this could otherwise be overwritten by the
        // insert below and resurrect a policy. This store is the in-memory
        // fixture the engine's tests drive from one task; a store that serves
        // concurrent writers is the persistent one, whose `replace_policy`
        // compares and writes in one transaction. The upgrade decides
        // idempotence from the value it reads here, which is correct for that
        // single writer.
        Ok(match self.policies.get(&policy.id) {
            None => false,
            Some(stored) if &stored == policy => false,
            Some(_) => {
                self.policies.insert(policy.id.clone(), policy.clone());
                true
            }
        })
    }

    async fn get_policy(&self, policy_id: &str) -> Result<Option<Policy>> {
        Ok(self.policies.get(policy_id))
    }

    async fn has_policy(&self, policy_id: &str) -> Result<bool> {
        Ok(self.policies.contains_key(policy_id))
    }

    async fn next_policy_counter(&self) -> Result<u64> {
        Ok(self.policy_counter.fetch_add(1, Ordering::SeqCst) + 1)
    }

    async fn list_policies(&self) -> Result<Vec<Policy>> {
        Ok(self.policies.values().collect())
    }

    async fn delete_policy(&self, policy_id: &str) -> Result<bool> {
        let removed = self.policies.remove(policy_id).is_some();
        if removed {
            self.relationships.remove(policy_id);
        }
        Ok(removed)
    }

    async fn store_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<()> {
        let (objects, object_node, bucket) =
            self.acquire_bucket(policy_id, &rel.resource, &rel.object_id, &rel.relation);
        let already_present = match &rel.subject {
            Subject::Entity(did) => {
                mark_present(&bucket.has_entities);
                bucket.entities.insert(did.clone(), ()).is_some()
            }
            Subject::Wildcard => bucket.wildcard.swap(true, Ordering::AcqRel),
            Subject::TypedWildcard { resource } => {
                mark_present(&bucket.has_typed_wildcards);
                bucket
                    .typed_wildcards
                    .insert(resource.clone(), ())
                    .is_some()
            }
            Subject::EntitySet { .. } => {
                mark_present(&bucket.has_entity_sets);
                bucket.entity_sets.insert(rel.subject.clone(), ()).is_some()
            }
        };
        if already_present {
            release_bucket(
                &objects,
                &rel.object_id,
                &object_node,
                &rel.relation,
                &bucket,
            );
        }
        Ok(())
    }

    async fn delete_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<bool> {
        let Some(objects) = self
            .relationships
            .get(policy_id)
            .and_then(|resources| resources.get(&rel.resource))
        else {
            return Ok(false);
        };
        let Some(object_node) = objects.get(&rel.object_id) else {
            return Ok(false);
        };
        let Some(bucket) = object_node.relations.get(&rel.relation) else {
            return Ok(false);
        };
        let removed = match &rel.subject {
            Subject::Entity(did) => bucket.entities.remove(did).is_some(),
            Subject::Wildcard => bucket.wildcard.swap(false, Ordering::AcqRel),
            Subject::TypedWildcard { resource } => {
                bucket.typed_wildcards.remove(resource.as_str()).is_some()
            }
            Subject::EntitySet { .. } => bucket.entity_sets.remove(&rel.subject).is_some(),
        };
        if removed {
            release_bucket(
                &objects,
                &rel.object_id,
                &object_node,
                &rel.relation,
                &bucket,
            );
        }
        Ok(removed)
    }

    async fn has_relationship(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<bool> {
        let Some(bucket) = self.get_bucket(policy_id, resource, object_id, relation) else {
            return Ok(false);
        };
        let present = match subject {
            Subject::Entity(did) => bucket.entities.contains_key(did),
            Subject::Wildcard => bucket.wildcard.load(Ordering::Acquire),
            Subject::TypedWildcard { resource } => {
                bucket.typed_wildcards.contains_key(resource.as_str())
            }
            Subject::EntitySet { .. } => bucket.entity_sets.contains_key(subject),
        };
        Ok(present)
    }

    async fn check_permission_direct(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Did,
    ) -> Result<bool> {
        let Some(bucket) = self.get_bucket(policy_id, resource, object_id, relation) else {
            return Ok(false);
        };
        Ok(
            (bucket.has_entities.load(Ordering::Acquire) && bucket.entities.contains_key(subject))
                || bucket.wildcard.load(Ordering::Acquire)
                || (bucket.has_typed_wildcards.load(Ordering::Acquire)
                    && bucket.typed_wildcards.keys().next().is_some()),
        )
    }

    async fn get_relation_subjects(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<Subject>> {
        let Some(bucket) = self.get_bucket(policy_id, resource, object_id, relation) else {
            return Ok(Vec::new());
        };
        let wildcard = bucket.wildcard.load(Ordering::Acquire);
        let mut subjects = Vec::with_capacity(
            bucket.entities.len()
                + bucket.typed_wildcards.len()
                + bucket.entity_sets.len()
                + usize::from(wildcard),
        );
        // Emit wildcards and entity sets before direct entities so evaluators
        // that charge a step per subject reach wildcards and entity sets first.
        if wildcard {
            subjects.push(Subject::Wildcard);
        }
        if bucket.has_typed_wildcards.load(Ordering::Acquire) {
            subjects.extend(
                bucket
                    .typed_wildcards
                    .keys()
                    .map(|resource| Subject::TypedWildcard { resource }),
            );
        }
        if bucket.has_entity_sets.load(Ordering::Acquire) {
            subjects.extend(bucket.entity_sets.keys());
        }
        if bucket.has_entities.load(Ordering::Acquire) {
            subjects.extend(bucket.entities.keys().map(Subject::Entity));
        }
        Ok(subjects)
    }

    async fn get_relation_targets(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<ObjectRef>> {
        let Some(bucket) = self.get_bucket(policy_id, resource, object_id, relation) else {
            return Ok(Vec::new());
        };
        if !bucket.has_entity_sets.load(Ordering::Acquire) {
            return Ok(Vec::new());
        }
        let mut targets = Vec::with_capacity(bucket.entity_sets.len());
        for subject in bucket.entity_sets.keys() {
            match subject {
                Subject::EntitySet {
                    resource,
                    object_id,
                    ..
                } => targets.push(ObjectRef::new(resource, object_id)),
                Subject::Entity(_) | Subject::TypedWildcard { .. } | Subject::Wildcard => {}
            }
        }
        Ok(targets)
    }

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<()> {
        if let Some(objects) = self
            .relationships
            .get(policy_id)
            .and_then(|resources| resources.get(resource))
        {
            objects.remove(object_id);
        }
        Ok(())
    }

    /// The in-memory fixture has one writer, so its scan is not validated: it
    /// decides from the tuples it holds, documented on
    /// [`ZanzibarStore::objects_with_relation_subject`].
    async fn objects_with_relation_subject(
        &self,
        policy_id: &str,
        resource: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<Vec<String>> {
        let Some(objects) = self
            .relationships
            .get(policy_id)
            .and_then(|resources| resources.get(resource))
        else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for (object_id, object_node) in objects.iter() {
            let Some(bucket) = object_node.relations.get(relation) else {
                continue;
            };
            let present = match subject {
                Subject::Entity(did) => {
                    bucket.has_entities.load(Ordering::Acquire) && bucket.entities.contains_key(did)
                }
                Subject::Wildcard => bucket.wildcard.load(Ordering::Acquire),
                Subject::TypedWildcard { resource } => {
                    bucket.has_typed_wildcards.load(Ordering::Acquire)
                        && bucket.typed_wildcards.contains_key(resource.as_str())
                }
                Subject::EntitySet { .. } => {
                    bucket.has_entity_sets.load(Ordering::Acquire)
                        && bucket.entity_sets.contains_key(subject)
                }
            };
            if present {
                found.push(object_id);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
