use crate::Domain;

/// Who holds a relation: an actor, or the members of a relation on another
/// object (a userset).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Subject<D>
where
    D: Domain,
{
    Actor(D::Actor),
    Userset { object: D::Object, relation: String },
}

/// (object, relation, subject): the subject holds the relation on the object.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tuple<D>
where
    D: Domain,
{
    pub object: D::Object,
    pub relation: String,
    pub subject: Subject<D>,
}

/// A document the new one links to in an immutable field bound to a policy
/// relation, such as a book's author.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Link<D>
where
    D: Domain,
{
    pub relation: String,
    pub object: D::Object,
}

/// The document `object` exists in `collection`, owned by the operation's
/// author. `links` are read from the document's first block.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Create<D>
where
    D: Domain,
{
    pub object: D::Object,
    pub collection: D::Object,
    pub links: Vec<Link<D>>,
}

/// The document collection `collection` moves to `version`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bump<D>
where
    D: Domain,
{
    pub collection: D::Object,
    pub version: D::Version,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action<D>
where
    D: Domain,
{
    Grant(Tuple<D>),
    Revoke(Tuple<D>),
    Create(Create<D>),
    Bump(Bump<D>),
}

/// One signed, immutable entry of the relationship log. `parents` are the
/// heads its author named: its causal past is everything reachable from them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Operation<D>
where
    D: Domain,
{
    pub id: D::OpId,
    pub author: D::Actor,
    pub parents: Vec<D::OpId>,
    pub action: Action<D>,
}
