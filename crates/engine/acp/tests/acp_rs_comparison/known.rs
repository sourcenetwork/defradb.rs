//! The differences between defradb.rs's policy rules and acp.rs's port that
//! are known, each with the policy it shows on, both outcomes, and the
//! acp1.5 decision or open question it belongs to (`design/20-acp-rs-move.md`,
//! section 6). Step 4 settles them one by one and removes the entries.

use crate::Summary;

/// One known difference.
pub struct Known {
    /// The case's key ([`crate::corpus::Case::key`]).
    pub key: &'static str,
    /// The policy shape, and where it is found.
    pub policy: &'static str,
    pub defradb: Summary,
    pub acp: Summary,
    /// The decision that settles it, or the open question.
    pub question: &'static str,
}

pub const KNOWN: &[Known] = &[];
