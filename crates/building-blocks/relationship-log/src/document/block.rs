use std::collections::BTreeMap;

use crate::Domain;

/// One block of a document's DAG, as the rules read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocBlock<D>
where
    D: Domain,
{
    pub id: D::BlockId,
    /// The verified signer, or the caller a node attested for.
    pub author: D::Actor,
    pub parents: Vec<D::BlockId>,
    /// The relationship operations its pinned view is the causal past of.
    /// For a document's first block, the document's create.
    pub pin: Vec<D::OpId>,
    /// Whether the block deletes the document.
    pub delete: bool,
}

/// A document and the blocks of it a node holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document<D>
where
    D: Domain,
{
    pub object: D::Object,
    pub blocks: Vec<DocBlock<D>>,
}

/// Why a block is refused. A refused block is never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal<D>
where
    D: Domain,
{
    /// Its pinned view holds less than the pinned view of `parent`.
    PinShrinks { parent: D::BlockId },
    /// Its author is neither a writer nor a finalizer of the document in its
    /// pinned view; in a document whose create is tentative, not a writer.
    NoStanding,
    /// It deletes the document and its author is not the document's owner.
    DeleteByOther,
}

/// What a block waits for before it can be judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait<D>
where
    D: Domain,
{
    /// A relationship operation it pins.
    Operation(D::OpId),
    /// A parent block, not held, waiting, or refused.
    Block(D::BlockId),
}

/// The standing of a stored block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// Its data counts toward the document's state.
    pub valid: bool,
    /// It is a stamp that counts: final, and vouching for what is beneath.
    pub stamp: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome<D>
where
    D: Domain,
{
    Refused(Refusal<D>),
    Waiting(Wait<D>),
    Stored(Verdict),
}

impl<D> Outcome<D>
where
    D: Domain,
{
    pub fn valid(&self) -> bool {
        matches!(self, Self::Stored(Verdict { valid: true, .. }))
    }
}

/// What the rules say of a document and its blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentJudgement<D>
where
    D: Domain,
{
    /// Its create counts in the whole log: the document exists.
    pub exists: bool,
    /// Some create of it is final: its stamps count, and it has finality.
    pub final_create: bool,
    /// The actor it is bound to, whether or not the create counts.
    pub owner: Option<D::Actor>,
    pub blocks: BTreeMap<D::BlockId, Outcome<D>>,
}

impl<D> DocumentJudgement<D>
where
    D: Domain,
{
    /// The blocks whose data counts.
    pub fn valid(&self) -> impl Iterator<Item = &D::BlockId> {
        self.blocks
            .iter()
            .filter(|(_, outcome)| outcome.valid())
            .map(|(id, _)| id)
    }
}
