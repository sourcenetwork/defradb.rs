//! Where work can be owed.

/// One place work can be owed: a kind of work, and the collection and the
/// object in it the work is for, such as one deferred index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Target {
    pub kind: &'static str,
    pub collection_short_id: u32,
    pub id: u32,
}
