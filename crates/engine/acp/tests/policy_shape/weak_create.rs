//! `weak_create`: the shape of `create`, its relations not authority relations.

use acp::policy_yaml::generate_parsed_policy_id as generate_policy_id;

use super::{accepted, parsed, publish, refusal, LIBRARY};

fn weak(expr: &str) -> String {
    format!("{LIBRARY}    weak_create: {expr}\n")
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.weak_create")]
fn weak_create_takes_the_shape_of_create() {
    accepted(&weak("author->contribute"));
    accepted(&weak("author->contribute & creator"));
    let error = refusal(&weak("author->contribute - creator"));
    assert!(
        error.contains(
            "collection weak_create of resource 'book' must be a union or intersection of relations and arrows: it uses difference"
        ),
        "{error}"
    );
    let error = refusal(
        &weak("author->contribute").replace("contributor + publisher", "contributor & publisher"),
    );
    assert!(
        error.contains(
            "permission 'author.contribute' must be a union of relations of 'author': it uses intersection"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.weak_create")]
fn weak_create_relations_may_be_managed() {
    let policy = weak("author->contribute").replace(
        "  - name: creator\n    types: [actor]\n",
        "  - name: creator\n    types: [actor, author->contributor]\n  - name: curator\n    types: [actor]\n    manages: [creator]\n",
    );
    accepted(&policy);
    accepted(&weak("creator"));
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.weak_create")]
fn an_empty_or_open_weak_create_is_refused() {
    let error = refusal(&weak("\"\""));
    assert!(
        error.contains(
            "collection weak_create of resource 'book' must not be empty: omit it to have no tentative creates"
        ),
        "{error}"
    );
    let error = refusal(&weak("\"*\""));
    assert!(
        error.contains(
            "collection weak_create of resource 'book' cannot be \"*\": omit create, or write \"*\" there, to let anyone create"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.weak_create")]
fn weak_create_is_part_of_the_policy_id_only_when_present() {
    let without = generate_policy_id(&parsed(LIBRARY), 1);
    let with = generate_policy_id(&parsed(&weak("author->contribute")), 1);
    assert_ne!(without, with);
    let built = publish(&weak("author->contribute")).unwrap();
    let book = built.get_resource("book").unwrap();
    assert_eq!(
        book.collection_weak_create.as_deref(),
        Some("author->contribute")
    );
    let json = serde_json::to_string(&publish(LIBRARY).unwrap()).unwrap();
    assert!(!json.contains("collection_weak_create"), "{json}");
}
