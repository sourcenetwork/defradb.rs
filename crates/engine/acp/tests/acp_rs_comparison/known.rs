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
        key: "80c438937121",
        policy: "an `actor` section that declares a relation (`actor.member`, used as \
                 `actor->member`); tests/policy_schema.rs",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "W2, no acp1.5 decision: acp's reader refuses relations on the actor \
                   resource (disabled since 2026-11-05); defradb.rs keeps them",
    },
    Known {
        key: "82bbd2a755c4",
        policy: "`types: [actor, group->member, actor:individual]` on a finalizer; \
                 policy_shape's authority test a_finalizer_through_an_owner_only_group_is_accepted",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "W2 `actor:individual`, no acp1.5 decision: acp reads it as an object of an \
                   undeclared resource `actor:individual`, which zanzi's compile refuses",
    },
    Known {
        key: "e1dc4cd8b6c4",
        policy: "`types: [actor:individual]`; tests/individual_actor_relation.rs",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "W2 `actor:individual`, as 82bbd2a755c4",
    },
    Known {
        key: "850eca96547a",
        policy: "`spec: defra` with Go's `read` and `write` and no `update` or `delete`; \
                 built by db's defra_write_grants_read_after_record_roundtrip",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "W2 `spec: defra`, no acp1.5 decision: defradb.rs requires `read` and \
                   `write`, acp's Specification::Defra `read`, `update` and `delete`",
    },
    Known {
        key: "fb7046a24e7c",
        policy: "as 850eca96547a, spelled `spec: DeFrA`",
        defradb: Summary::Accepted,
        acp: Summary::Refused,
        question: "W2 `spec: defra`, as 850eca96547a",
    },
];
