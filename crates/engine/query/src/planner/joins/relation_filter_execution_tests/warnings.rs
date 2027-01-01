use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::json;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

use super::{
    books, people, publishers, CType, Field, FieldDescription, FieldKind, Filter, Planner, Select,
};
use crate::plan::JoinSide;

#[derive(Default)]
struct JoinWarnings(AtomicUsize);

impl Subscriber for JoinWarnings {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() == &Level::WARN && metadata.fields().field("expected_fk_field").is_some()
    }

    fn event(&self, _: &Event<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

#[test]
fn unidirectional_filters_do_not_warn_about_missing_target_keys() {
    let mut authors = people();
    authors.fields.retain(|field| field.name != "authoredBooks");
    authors.fields.extend([
        FieldDescription::new(
            "4",
            "employer",
            FieldKind::relation("Publisher", false),
            CType::LwwRegister,
        )
        .with_relation_name("employment")
        .as_primary(),
        FieldDescription::new("5", "_employerID", FieldKind::doc_id(), CType::LwwRegister)
            .with_relation_name("employment")
            .as_primary(),
    ]);
    let warnings = Arc::new(JoinWarnings::default());
    tracing::subscriber::with_default(warnings.clone(), || {
        // A genuinely missing local key must reach this subscriber.
        let books = books();
        let author = books.field_by_name("author").unwrap().clone();
        JoinSide::new(authors.clone(), author, 0).unwrap();
        assert_eq!(warnings.0.swap(0, Ordering::Relaxed), 1);

        let planner = Planner::new(vec![authors, books, publishers()]);
        for condition in [
            json!({"author": {"name": {"_eq": "David"}}}),
            json!({"_and": [{"author": {"_docID": {"_eq": super::doc_id("David")}}}]}),
            json!({"_or": [{"author": {"name": {"_eq": "David"}}}]}),
            json!({"author": {"employer": {"name": {"_eq": "Penguin"}}}}),
        ] {
            let select = Select::new("Book")
                .with_field(Field::new("title"))
                .with_filter(Filter::from_conditions(
                    condition.as_object().unwrap().clone(),
                ));
            let plan = planner.plan(&select).unwrap();
            assert!(
                plan.explain().to_string().contains("typeIndexJoin"),
                "{condition}"
            );
            assert_eq!(warnings.0.load(Ordering::Relaxed), 0, "{condition}");
        }
    });
}
