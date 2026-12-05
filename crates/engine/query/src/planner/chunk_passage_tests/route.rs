//! Which passage queries the vector index answers.

use std::sync::Arc;

use super::library::{chunk, Library};
use super::{answer, passages, planner, Validator};
use crate::planner::PlanNode;

fn library() -> Arc<Library> {
    Arc::new(Library::new(vec![
        chunk(0, 0, [2.0, 0.0]),
        chunk(0, 1, [1.0, 0.0]),
    ]))
}

/// The node kinds of the plan for `query`, from the top down.
fn plan_kinds(query: &str) -> Vec<&'static str> {
    let select = &crate::parse_query(query).unwrap()[0];
    let result = planner(&library(), None)
        .plan_with_index_info(select)
        .unwrap();
    let mut kinds = Vec::new();
    let mut node: Option<&dyn PlanNode> = Some(result.plan.as_ref());
    while let Some(current) = node {
        kinds.push(current.kind());
        node = current.source();
    }
    kinds
}

#[test]
fn a_routed_passage_search_is_checked_in_its_scan() {
    // The scan checks each chunk, so nothing above it may drop one again.
    assert!(!plan_kinds(&passages(", limit: 1")).contains(&"permissionFilterNode"));
    assert!(plan_kinds(&passages("")).contains(&"permissionFilterNode"));
}

#[test]
fn read_rules_do_not_keep_a_passage_search_off_the_index() {
    for collection in [super::library::PARENTS, super::library::CHUNKS] {
        let validator = Validator::refusing(collection, Vec::new());
        let found = answer(&library(), Some(validator), &passages(", limit: 1"));
        assert_eq!(found.reasons, Vec::<String>::new());
        assert_eq!(
            found.scan["vectorIndex"],
            serde_json::json!("Article__body_chunk_body_v_ASC")
        );
    }
}

#[test]
fn other_passage_queries_score_every_chunk_and_say_why() {
    let one = Library::chunk_id(1);
    let descending = "order: {_alias: {sim: DESC}}";
    for (arguments, reason, rows) in [
        (
            format!("{descending}, limit: 1, filter: {{text: {{_like: \"%\"}}}}"),
            "filter",
            1,
        ),
        (
            format!("{descending}, limit: 1, docID: [\"{one}\"]"),
            "filter",
            1,
        ),
        (descending.to_string(), "noLimit", 2),
        (
            "order: {_alias: {sim: ASC}}, limit: 1".to_string(),
            "notOrderedBySimilarityDesc",
            1,
        ),
        (
            format!("{descending}, limit: 1, showDeleted: true"),
            "showDeleted",
            1,
        ),
    ] {
        let query = passages("").replace(descending, &arguments);
        let found = answer(&library(), None, &query);
        assert_eq!(found.reasons, vec![reason.to_string()], "{query}");
        assert_eq!(found.rows.len(), rows, "{query}");
        assert!(found.scan.get("vectorIndex").is_none(), "{query}");
    }
}
