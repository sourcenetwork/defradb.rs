use crate::binding::Bindings;
use crate::{Action, Context, Domain, Log, Revision};

/// What is fixed by the operations and the context alone, before anything is
/// judged: where each object lives, who owns it, and the revision each
/// operation is judged under.
pub(crate) struct Facts<'a, D>
where
    D: Domain,
{
    pub(crate) log: &'a Log<D>,
    pub(crate) context: &'a Context<D>,
    bindings: Bindings<D>,
    bump_targets: Vec<Option<usize>>,
    revisions: Vec<Option<usize>>,
}

impl<'a, D> Facts<'a, D>
where
    D: Domain,
{
    pub(crate) fn new(log: &'a Log<D>, context: &'a Context<D>) -> Self {
        let mut facts = Self {
            log,
            context,
            bindings: Bindings::new(log, context),
            bump_targets: Vec::with_capacity(log.len()),
            revisions: Vec::with_capacity(log.len()),
        };
        facts.bump_targets = (0..log.len()).map(|at| facts.bump_target_of(at)).collect();
        facts.revisions = (0..log.len()).map(|at| facts.revision_of(at)).collect();
        facts
    }

    pub(crate) fn is_collection(&self, object: &D::Object) -> bool {
        self.context.collection(object).is_some()
    }

    /// The collection `object` is stored in: itself for a collection, the one
    /// its bound creates name for a document.
    pub(crate) fn home<'o>(&'o self, object: &'o D::Object) -> Option<&'o D::Object> {
        if self.is_collection(object) {
            return Some(object);
        }
        let first = self.bindings.canonical(object)?;
        let collection = &self.log.create(first)?.collection;
        self.is_collection(collection).then_some(collection)
    }

    /// The owner of `object`: given for a collection, its creator for a
    /// document. Whether a create of it counts is judged apart.
    pub(crate) fn owner(&self, object: &D::Object) -> Option<&D::Actor> {
        if let Some(collection) = self.context.collection(object) {
            return Some(&collection.owner);
        }
        let first = self.bindings.canonical(object)?;
        Some(&self.log.op(first).author)
    }

    /// Whether the binding of its object admits the create at `at`: written
    /// by the object's creator, and agreeing with the creator's other
    /// creates of it.
    pub(crate) fn bound(&self, at: usize) -> bool {
        self.bindings.admits(at)
    }

    pub(crate) fn resource(&self, object: &D::Object) -> Option<&str> {
        let home = self.home(object)?;
        Some(self.context.collection(home)?.resource.as_str())
    }

    /// The collection an operation belongs to, whose revision it is judged
    /// under and whose bumps withdraw it.
    pub(crate) fn op_home(&self, at: usize) -> Option<&D::Object> {
        match &self.log.op(at).action {
            Action::Bump(bump) => Some(&bump.collection).filter(|c| self.is_collection(c)),
            Action::Create(create) => Some(&create.collection).filter(|c| self.is_collection(c)),
            Action::Grant(tuple) | Action::Revoke(tuple) => self.home(&tuple.object),
        }
    }

    /// The revision a bump moves its collection to, when it has an effect at
    /// all: written by the collection's owner and naming a version in force.
    pub(crate) fn bump_target(&self, at: usize) -> Option<usize> {
        self.bump_targets[at]
    }

    fn bump_target_of(&self, at: usize) -> Option<usize> {
        let op = self.log.op(at);
        let Action::Bump(bump) = &op.action else {
            return None;
        };
        let collection = self.context.collection(&bump.collection)?;
        if collection.owner != op.author {
            return None;
        }
        self.context.version(&bump.version)
    }

    /// The position of the revision in force for an operation: the furthest
    /// among the collection's start and the bumps of its collection in its
    /// causal past.
    pub(crate) fn revision_index(&self, at: usize) -> Option<usize> {
        self.revisions[at]
    }

    pub(crate) fn revision(&self, at: usize) -> Option<&'a Revision> {
        Some(self.context.revision(self.revisions[at]?))
    }

    /// The relations a permission of `object`'s resource reads, under the
    /// revision in force for the operation at `at`.
    pub(crate) fn permission_relations(
        &self,
        at: usize,
        object: &D::Object,
        permission: &str,
    ) -> &'a [String] {
        let found = self.revision(at).and_then(|revision| {
            let resource = self.resource(object)?;
            revision
                .resources
                .get(resource)?
                .permissions
                .get(permission)
        });
        found.map_or(&[], Vec::as_slice)
    }

    /// Whether `actor` holds `permission` on `object` as its owner: the owner
    /// of an object holds every permission its resource declares, under the
    /// revision in force for the operation at `at` (the engine's
    /// discretionary transform joins `owner` into every permission).
    pub(crate) fn owner_holds(
        &self,
        at: usize,
        actor: &D::Actor,
        object: &D::Object,
        permission: &str,
    ) -> bool {
        if self.owner(object) != Some(actor) {
            return false;
        }
        self.revision(at)
            .zip(self.resource(object))
            .and_then(|(revision, resource)| revision.resources.get(resource))
            .is_some_and(|rules| rules.permissions.contains_key(permission))
    }

    /// Whether the revision in force for the operation at `at` lets
    /// `relation` on `object` take the members of `member` on `group`.
    pub(crate) fn follows_userset(
        &self,
        at: usize,
        object: &D::Object,
        relation: &str,
        group: &D::Object,
        member: &str,
    ) -> bool {
        let (Some(revision), Some(resource), Some(group_resource)) = (
            self.revision(at),
            self.resource(object),
            self.resource(group),
        ) else {
            return false;
        };
        revision
            .relation(resource, relation)
            .is_some_and(|rules| rules.accepts_userset(group_resource, member))
    }

    fn revision_of(&self, at: usize) -> Option<usize> {
        let home = self.op_home(at)?;
        let start = self.context.collection(home)?.start;
        let seen = self
            .log
            .bumps_of(home)
            .iter()
            .filter(|&&bump| self.log.precedes(bump, at))
            .filter_map(|&bump| self.bump_target(bump));
        Some(seen.fold(start, usize::max))
    }
}
