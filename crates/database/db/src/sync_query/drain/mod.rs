//! One page of a sync query's tree: planned on a snapshot, the tree edited
//! outside any transaction, then applied with the root record, the member
//! index, the backfill's place and the log in one commit
//! (`proofs/tla/QueryTreeMaintenance.tla`, `proofs/tla/OwedPage.tla`).

mod apply;
mod plan;
mod resolve;

use datastore::NamespaceView;
use storage::stores::prolly_nodes::Publication;

use super::record::{Fill, RootRecord};

pub(crate) use apply::{apply, prepare};
pub(crate) use plan::plan;

/// One page of one query's work.
pub(crate) struct Plan {
    pub(crate) collection: u32,
    pub(crate) query: u32,
    pub(crate) work: Work,
}

pub(crate) enum Work {
    /// The query was removed: delete a page of what it kept.
    Cleanup(Cleanup),
    /// Move a page of documents into or out of the tree.
    Tree(Box<TreePage>),
}

/// A page of a removed query's member index and log, and, once both are
/// empty, its records, tree roots and registration.
pub(crate) struct Cleanup {
    members: Vec<Vec<u8>>,
    log: Option<(u64, u64)>,
    last: bool,
    publication: Option<Publication>,
}

/// A page of documents, from the backfill or the log.
pub(crate) struct TreePage {
    base: RootRecord,
    edits: Vec<Edit>,
    /// Documents that could not be read, each with why; they stay owed.
    failed: Vec<(u64, String)>,
    /// Documents carried forward untried.
    skipped: Vec<u64>,
    /// The log entries the page covers.
    log: Option<(u64, u64)>,
    fill: Option<FillStep>,
    full: bool,
    next: RootRecord,
    publication: Option<Publication>,
}

/// The backfill's place as the plan read it, and where the page leaves it:
/// `None` once the page reached the fence.
struct FillStep {
    read: Fill,
    next: Option<Fill>,
}

/// What a document's entry becomes.
enum Edit {
    Put {
        doc: u64,
        key: Vec<u8>,
        value: Vec<u8>,
    },
    Drop {
        doc: u64,
        key: Vec<u8>,
    },
    Keep {
        doc: u64,
    },
}

impl TreePage {
    /// Whether the page only carries documents it skipped, which would
    /// renumber them and change nothing else.
    pub(crate) fn only_skipped(&self) -> bool {
        self.fill.is_none()
            && self.edits.is_empty()
            && self.failed.is_empty()
            && !self.skipped.is_empty()
            && !self.full
    }
}

impl Edit {
    fn doc(&self) -> u64 {
        match self {
            Self::Put { doc, .. } | Self::Drop { doc, .. } | Self::Keep { doc } => *doc,
        }
    }
}

/// The snapshot views a plan reads documents through.
struct Views {
    datastore: NamespaceView,
    systemstore: NamespaceView,
    headstore: NamespaceView,
}
