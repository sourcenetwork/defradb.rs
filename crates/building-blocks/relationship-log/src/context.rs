use rapidhash::{HashMapExt as _, RapidHashMap};

use crate::{Domain, Error, Result, Revision};

/// A document collection that uses the policy. Its owner is read from its ID
/// and is given: the collection's create is not an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collection<D>
where
    D: Domain,
{
    pub owner: D::Actor,
    /// The policy resource the collection maps to.
    pub resource: String,
    /// The position, on the chain of revisions in force, of the revision the
    /// collection's first version names.
    pub start: usize,
}

/// Everything the valid set depends on besides the operations: the policy
/// revisions in force, the versions bumps can name, and the collections.
///
/// The revisions in force are one chain, oldest first: choosing it among
/// forks is the caller's (the fork rule). A version that is void, or names a
/// void revision, is simply absent, and a bump naming it has no effect.
#[derive(Clone, Debug)]
pub struct Context<D>
where
    D: Domain,
{
    revisions: Vec<Revision>,
    versions: RapidHashMap<D::Version, usize>,
    collections: RapidHashMap<D::Object, Collection<D>>,
    creators: RapidHashMap<D::Object, D::Actor>,
    everyone: Option<D::Actor>,
}

impl<D> Context<D>
where
    D: Domain,
{
    pub fn new(revisions: Vec<Revision>) -> Self {
        Self {
            revisions,
            versions: RapidHashMap::new(),
            collections: RapidHashMap::new(),
            creators: RapidHashMap::new(),
            everyone: None,
        }
    }

    /// `version` commits to the revision at `revision` on the chain.
    pub fn with_version(mut self, version: D::Version, revision: usize) -> Result<Self> {
        self.check(revision)?;
        self.versions.insert(version, revision);
        Ok(self)
    }

    pub fn with_collection(mut self, id: D::Object, collection: Collection<D>) -> Result<Self> {
        self.check(collection.start)?;
        self.collections.insert(id, collection);
        Ok(self)
    }

    /// `object` is bound to `creator`: its first block names or is signed by
    /// them, so a create of it by anyone else is refused. Without a creator
    /// given, an object's creates bind it when they agree on their author.
    pub fn with_creator(mut self, object: D::Object, creator: D::Actor) -> Self {
        self.bind(object, creator);
        self
    }

    /// Bind `object` to `creator`, as [`Context::with_creator`] does.
    pub fn bind(&mut self, object: D::Object, creator: D::Actor) {
        self.creators.insert(object, creator);
    }

    /// A grant to `everyone` (the `*` actor) gives the relation to every
    /// actor, for authority as for tuples.
    pub fn with_everyone(mut self, everyone: D::Actor) -> Self {
        self.everyone = Some(everyone);
        self
    }

    /// Whether a grant to `holder` gives its relation to `actor`.
    pub(crate) fn holds(&self, holder: &D::Actor, actor: &D::Actor) -> bool {
        holder == actor || self.everyone.as_ref() == Some(holder)
    }

    fn check(&self, index: usize) -> Result<()> {
        if index < self.revisions.len() {
            Ok(())
        } else {
            Err(Error::UnknownRevision {
                index,
                count: self.revisions.len(),
            })
        }
    }

    pub(crate) fn revision(&self, index: usize) -> &Revision {
        &self.revisions[index]
    }

    pub(crate) fn version(&self, version: &D::Version) -> Option<usize> {
        self.versions.get(version).copied()
    }

    pub(crate) fn collection(&self, id: &D::Object) -> Option<&Collection<D>> {
        self.collections.get(id)
    }

    pub(crate) fn creator(&self, object: &D::Object) -> Option<&D::Actor> {
        self.creators.get(object)
    }

    pub(crate) fn collections(&self) -> impl Iterator<Item = (&D::Object, &Collection<D>)> {
        self.collections.iter()
    }
}
