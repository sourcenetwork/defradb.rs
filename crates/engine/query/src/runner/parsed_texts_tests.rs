use std::sync::Arc;

use async_trait::async_trait;
use rapidhash::RapidHashMap;
use regolith::sync::Atom;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind};
use serde_json::{json, Value as JsonValue};

use super::ParsedTexts;
use crate::error::Result;
use crate::executor::QueryRequest;
use crate::fetcher::CollectionProvider;
use crate::query_parse::ParsedOperation;
use crate::test_utils::MockFetcher;
use crate::QueryRunner;

const BY_NAME: &str = "query($v: String) { Users(filter: {name: {_eq: $v}}) { name } }";

/// One `Users` collection whose `name` field a test can give another kind.
struct Provider(Atom<Arc<CollectionVersion>>);

impl Provider {
    fn new() -> Arc<Self> {
        Arc::new(Self(Atom::new(users(FieldKind::string()))))
    }
}

fn users(name: FieldKind) -> Arc<CollectionVersion> {
    let name = FieldDescription::new("1", "name", name, CType::LwwRegister);
    Arc::new(CollectionVersion::new("Users", "v1", "users", vec![name]))
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionProvider for Provider {
    async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        Ok(Some(self.0.load_clone()).filter(|users| users.name == name))
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        Ok(vec!["Users".to_owned()])
    }
}

fn runner(provider: &Arc<Provider>) -> QueryRunner {
    QueryRunner::with_provider(MockFetcher::new(), provider.clone())
}

fn parse(runner: &QueryRunner, text: &str, variables: JsonValue) -> Result<String> {
    let variables: RapidHashMap<String, JsonValue> = serde_json::from_value(variables).unwrap();
    let request = QueryRequest::new(text);
    let operation = workers::block_on(runner.checked_operation(&request, Some(&variables)));
    operation.unwrap().map(|operation| match operation {
        ParsedOperation::Query { selects, .. } => format!("{:?}", selects[0].filter),
        other => format!("{other:?}"),
    })
}

#[test]
fn a_text_is_parsed_once_and_takes_each_requests_variables() {
    let runner = runner(&Provider::new());
    let ada = parse(&runner, BY_NAME, json!({"v": "Ada"})).unwrap();
    let bob = parse(&runner, BY_NAME, json!({"v": "Bob"})).unwrap();
    assert!(ada.contains("Ada") && bob.contains("Bob"), "{ada} {bob}");
    assert_eq!(runner.parsed_texts.parse_count(), 1);
}

/// A variable no request value fills is taken out of the text: out of that
/// request's copy, not out of the one that is kept.
#[test]
fn a_request_without_a_variable_leaves_it_in_the_kept_text() {
    let runner = runner(&Provider::new());
    let without = parse(&runner, BY_NAME, json!({})).unwrap();
    let with = parse(&runner, BY_NAME, json!({"v": "Ada"})).unwrap();
    assert!(!without.contains("_eq"), "{without}");
    assert!(with.contains("Ada"), "{with}");
    assert_eq!(runner.parsed_texts.parse_count(), 1);
}

#[test]
fn a_kept_text_is_checked_again_when_the_schema_changes() {
    let provider = Provider::new();
    let runner = runner(&provider);
    parse(&runner, BY_NAME, json!({"v": "Ada"})).unwrap();

    provider.0.store(users(FieldKind::int()));
    let refused = parse(&runner, BY_NAME, json!({"v": "Ada"})).unwrap_err();
    assert!(refused.to_string().contains("$v"), "{refused}");

    provider.0.store(users(FieldKind::string()));
    parse(&runner, BY_NAME, json!({"v": "Ada"})).unwrap();
    assert_eq!(runner.parsed_texts.parse_count(), 1);
}

/// Requests that see different builds of the schema share one text, and each
/// build is checked once however they alternate.
#[cfg(feature = "introspection")]
#[test]
fn a_text_remembers_every_build_a_node_serves_at_once() {
    let provider = Provider::new();
    let builds: Vec<_> = (0..4)
        .map(|_| {
            let runner = runner(&provider);
            workers::block_on(runner.request_schema()).unwrap().unwrap()
        })
        .collect();
    let text = ParsedTexts::default().parse(&BY_NAME.to_owned()).unwrap();
    for build in &builds[..3] {
        assert!(!text.checked_against(build));
        text.passed(build);
    }
    assert!(builds[..3].iter().all(|build| text.checked_against(build)));
    text.passed(&builds[3]);
    assert!(text.checked_against(&builds[3]));
    assert!(!text.checked_against(&builds[0]), "the oldest is forgotten");
}

#[test]
fn a_text_that_does_not_parse_is_not_kept() {
    let runner = runner(&Provider::new());
    for _ in 0..2 {
        assert!(parse(&runner, "query($v: String) { Users(", json!({})).is_err());
    }
    assert_eq!(runner.parsed_texts.held(), (0, 0));
}

/// A `$` in a literal is no variable: the request gets its answer and leaves
/// the texts that do declare one where they are.
#[test]
fn a_text_that_declares_no_variable_is_not_kept() {
    let runner = runner(&Provider::new());
    parse(&runner, BY_NAME, json!({"v": "Ada"})).unwrap();
    let held = runner.parsed_texts.held();
    let literal = r#"{ Users(filter: {name: {_eq: "$5"}}) { name } }"#;
    let filter = parse(&runner, literal, json!({})).unwrap();
    assert!(filter.contains("$5"), "{filter}");
    assert_eq!(runner.parsed_texts.held(), held);
}

#[test]
fn the_oldest_texts_leave_when_the_budget_is_full() {
    const BUDGET: usize = 32 * 1024;
    let texts = ParsedTexts::with_budget(BUDGET);
    let text =
        |i: usize| format!("query($v: String) {{ Users{i}(filter: {{name: $v}}) {{ name }} }}");
    for i in 0..200 {
        texts.parse(&text(i)).unwrap();
        let (held, bytes) = texts.held();
        assert!(held > 0 && bytes <= BUDGET, "{held} texts, {bytes} bytes");
    }
    let (held, _) = texts.held();
    assert!(held < 200, "nothing left");
    texts.parse(&text(199)).unwrap();
    assert_eq!(texts.parse_count(), 200, "the newest stays");
    texts.parse(&text(0)).unwrap();
    assert_eq!(texts.parse_count(), 201, "the oldest left");
}

/// The charge grows with everything a text can hold, at any depth.
#[test]
fn a_text_is_charged_for_all_it_holds() {
    let long = "x".repeat(10_000);
    for text in [
        format!("query {long} {{ a }}"),
        format!("query($v: String = \"{long}\") {{ a }}"),
        format!("query($v: [{long}!]) {{ a }}"),
        format!("{{ a {{ {long}: b }} }}"),
        format!("{{ a(b: [{{c: {long}}}]) }}"),
        format!("{{ a(b: {{{long}: 1}}) }}"),
        format!("{{ a(b: ${long}) }}"),
        format!("{{ a @{long} }}"),
        format!("{{ ...{long} }}"),
        format!("{{ ... on {long} {{ a }} }}"),
        format!("{{ ... {{ {long} }} }}"),
        format!("fragment f on {long} {{ a }}"),
        format!("mutation {long} {{ a }}"),
        format!("subscription {{ {long} }}"),
    ] {
        let document = crate::query_parse::parse_document(&text)
            .unwrap()
            .into_static();
        let bytes = super::document_bytes(&document);
        assert!(bytes >= 10_000, "{bytes} for {}", &text[..20]);
    }
}
