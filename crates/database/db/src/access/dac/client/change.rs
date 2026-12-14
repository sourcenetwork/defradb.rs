//! What a relationship change names and what it did.

/// One document relationship: `target` holding `relation` on document
/// `doc_id` of collection `collection`.
#[derive(Clone, Copy)]
pub struct DocRelationship<'a> {
    pub collection: &'a str,
    pub doc_id: &'a str,
    pub relation: &'a str,
    pub target: &'a str,
}

/// What a relationship change made inside a transaction did. Document ACP
/// joined the transaction and the change is among its writes: it takes
/// effect, for every reader, when the transaction commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelationshipChange {
    /// Whether the relationship was there before the change: an add of one
    /// that existed changed nothing, and so did a delete of one that did not.
    pub existed: bool,
}

impl RelationshipChange {
    /// What an add answers as a boolean: whether the relationship existed
    /// already.
    pub fn existed_already(self) -> bool {
        self.existed
    }

    /// What a delete answers as a boolean: whether a relationship was found
    /// to delete.
    pub fn record_found(self) -> bool {
        self.existed
    }
}
