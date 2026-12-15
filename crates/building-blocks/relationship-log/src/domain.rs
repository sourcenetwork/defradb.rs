use std::fmt::Debug;
use std::hash::Hash;

/// A value the log compares, orders and indexes: an operation ID, an actor,
/// an object or a collection version.
pub trait Key: Clone + Debug + Eq + Ord + Hash {}

impl<T> Key for T where T: Clone + Debug + Eq + Ord + Hash {}

/// The types a log is written in. The library never looks inside them: an
/// operation ID is later a CID, an actor a DID, an object a DocID or a
/// collection ID, a version a collection version's CID.
///
/// The marker type itself carries no data; the bounds let the library derive
/// comparisons on types that are generic over it.
pub trait Domain: Clone + Debug + Eq + Ord + Hash {
    /// Identifies one operation.
    type OpId: Key;
    /// The verified signer of an operation.
    type Actor: Key;
    /// A collection or a document.
    type Object: Key;
    /// What a bump names: a collection version.
    type Version: Key;
    /// Identifies one block of a document: later its CID.
    type BlockId: Key;
}
