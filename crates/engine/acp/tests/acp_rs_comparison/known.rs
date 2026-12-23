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

pub const KNOWN: &[Known] = &[
    Known {
        key: "5672f446ec85",
        policy: "a relation named `share`, like a permission every document has; testo policy_language::evaluable",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "S2, S3: a policy without a model is refused at publish (coordinator ruling after decision 53); defradb.rs's own copy, deleted in step 6, has no model to compile",
    },
    Known {
        key: "e264e49be588",
        policy: "`read: reader - parent->share` with `share: reader`, an exclusion the closure closes into a recursion; testo policy_language::evaluable",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "S2, S3: a policy without a model is refused at publish (coordinator ruling after decision 53); defradb.rs's own copy, deleted in step 6, has no model to compile",
    },
    Known {
        key: "833c413f0aee",
        policy: "`read: team->member`, an arrow to a relation of the linked document; testo policy_language::evaluable",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "S2, S3: a policy without a model is refused at publish (coordinator ruling after decision 53); defradb.rs's own copy, deleted in step 6, has no model to compile",
    },
];
