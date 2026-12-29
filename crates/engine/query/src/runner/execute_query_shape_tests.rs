//! The text `QueryRunner::execute_query` runs is checked against the selector
//! input types before it executes, as a request the executor runs is.

use schema::{CType, CollectionVersion, FieldDescription, FieldKind};

use crate::runner::QueryRunner;
use crate::test_utils::MockFetcher;

fn runner() -> QueryRunner {
    let author = CollectionVersion::new(
        "Author",
        "v1",
        "coll-author",
        vec![
            FieldDescription::new("0", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("1", "name", FieldKind::string(), CType::LwwRegister),
            FieldDescription::new("2", "age", FieldKind::int(), CType::LwwRegister),
            FieldDescription::new("3", "born", FieldKind::datetime(), CType::LwwRegister),
        ],
    );
    QueryRunner::new(MockFetcher::new(), vec![author])
}

async fn refused(query: &str) -> String {
    runner()
        .execute_query(query)
        .await
        .expect_err("the query is refused")
        .to_string()
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_selector_without_its_field_is_refused_before_it_runs() {
    workers::block_on(async {
        assert_eq!(
            refused("{ SUM(Author: {}) }").await,
            "Argument \"Author\" has invalid value {}.\nIn field \"field\": Expected \"AuthorNumericFieldsArg!\", found null."
        );
        assert_eq!(
            refused("{ AVG(Author: {field: name}) }").await,
            "Argument \"Author\" has invalid value {field: name}.\nIn field \"field\": Expected type \"AuthorNumericFieldsArg\", found name."
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.selector-validation")]
fn a_selector_with_an_unknown_key_over_commits_is_refused_before_it_runs() {
    workers::block_on(async {
        assert_eq!(
            refused("{ _commits { COUNT(links: {junk: 1}) } }").await,
            "Argument \"links\" has invalid value {junk: 1}.\nIn field \"junk\": Unknown field."
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.invalid")]
fn a_date_aggregate_that_is_not_valid_is_refused_before_it_runs() {
    workers::block_on(async {
        assert_eq!(
            refused("{ EARLIEST(Author: {field: name}) }").await,
            "Argument \"Author\" has invalid value {field: name}.\nIn field \"field\": Expected type \"AuthorDateFieldsArg\", found name."
        );
        assert_eq!(
            refused("{ AVG(Author: {duration: {from: born, to: name, unit: DAYS}}) }").await,
            "Argument \"Author\" has invalid value {duration: {from: born, to: name, unit: DAYS}}.\nIn field \"duration\": In field \"to\": Expected type \"AuthorDurationArg\", found name."
        );
        assert_eq!(
            refused("{ AVG(Author: {}) }").await,
            "Argument \"Author\" has invalid value {}.\nIn field \"field\": Expected \"AuthorNumericFieldsArg!\", found null."
        );
    })
    .unwrap()
}
