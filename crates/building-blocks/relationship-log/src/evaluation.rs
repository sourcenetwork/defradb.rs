use std::collections::{BTreeMap, BTreeSet};

use crate::{Domain, Tuple};

/// What a view of the log says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evaluation<D>
where
    D: Domain,
{
    /// The operations that count.
    pub valid: BTreeSet<D::OpId>,
    /// The operations that are final: never void, in any view that holds them.
    pub finals: BTreeSet<D::OpId>,
    /// The operations not authorized in their own causal past. A node refuses
    /// them on arrival; they are never valid while the revisions in force
    /// stay the same.
    pub refused: BTreeSet<D::OpId>,
    /// Every tuple named by a valid grant that no valid revocation cancels.
    pub tuples: BTreeSet<Tuple<D>>,
    /// The owner of every collection, and of every document with a valid
    /// create.
    pub owners: BTreeMap<D::Object, D::Actor>,
}
