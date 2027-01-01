//! The documents a write hands its plan node.

use std::sync::Arc;

use schema::{CollectionVersion, PolicyDescription};

use super::mutation::AuthorizedMutation;
use crate::document::DocumentMapping;
use crate::mapper::Mutation;

/// An update or delete under a policy that reaches execution with no checked
/// set is refused, however its documents were named or resolved; an add, and
/// an upsert that names and matches nothing, write what no check covers.
#[test]
#[mantra_macros::req_test("defra.acp.untargeted_mutation")]
fn a_write_under_a_policy_without_a_checked_set_is_refused() {
    let mut users = CollectionVersion::new("User", "v1", "coll-user", Vec::new());
    users.policy = Some(PolicyDescription::new("policy", "users"));
    let users = Arc::new(users);
    let unchecked = |resolved: Option<&str>| AuthorizedMutation {
        collection: Arc::clone(&users),
        mapping: DocumentMapping::new(),
        resolved_doc_ids: resolved.map(|id| vec![id.to_owned()]),
        acp_filtered_doc_ids: None,
    };
    let named = |mut mutation: Mutation| {
        mutation.doc_ids = Some(vec!["bae-named".to_owned()].into());
        mutation
    };

    for (mutation, resolved) in [
        (Mutation::update("User"), None),
        (Mutation::delete("User"), None),
        (Mutation::delete("User"), Some("bae-resolved")),
        (named(Mutation::update("User")), None),
        (named(Mutation::upsert("User")), None),
        (Mutation::upsert("User"), Some("bae-resolved")),
    ] {
        let error = unchecked(resolved)
            .write_targets(&mutation)
            .expect_err("nothing was checked");
        assert!(
            error
                .to_string()
                .contains("mutation on a collection with a policy has no checked target set"),
            "{error}"
        );
    }
    for mutation in [Mutation::create("User"), Mutation::upsert("User")] {
        let (_, _, targets) = unchecked(None).write_targets(&mutation).unwrap();
        assert_eq!(targets, None);
    }
}
