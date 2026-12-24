use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use defra_http::handlers::index::{
    go_create_index, go_list_all_indexes, go_list_indexes, GoCreateIndexRequest,
    GoIndexedFieldDescription,
};
use defra_http::identity_extractor::ExtractIdentity;
use defra_http::mock::{MockIndexOperations, MockQueryExecutor};
use defra_http::router::AppStateBuilder;
use schema::{IndexDescription, IndexKind, IndexedFieldDescription};

#[nuclei::test]
async fn listings_keep_the_embedded_description_shape_for_every_kind() {
    for kind in [
        IndexKind::Ordered(schema::OrderedIndexDescription { unique: true }),
        IndexKind::Vector(schema::VectorIndexDescription {
            dimensions: 3,
            ..Default::default()
        }),
        IndexKind::FullText(schema::FullTextIndexDescription::new("field")),
    ] {
        let unique = matches!(kind, IndexKind::Ordered(_));
        let fields = vec![IndexedFieldDescription {
            name: "field".into(),
            descending: unique,
        }];
        let state = AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
            .with_index(Arc::new(MockIndexOperations::new()))
            .build();
        let request = GoCreateIndexRequest {
            name: Some("by_field".into()),
            fields: vec![GoIndexedFieldDescription {
                name: "field".into(),
                descending: unique,
            }],
            unique,
            vector: match &kind {
                IndexKind::Vector(config) => Some(*config),
                _ => None,
            },
            fulltext: match &kind {
                IndexKind::FullText(config) => Some(config.clone()),
                _ => None,
            },
            build_in_background: false,
        };
        let Json(created) = go_create_index(
            State(state.clone()),
            ExtractIdentity::anonymous(),
            HeaderMap::new(),
            Path("Book".into()),
            Json(request),
        )
        .await
        .unwrap();
        let created = serde_json::to_value(created).unwrap();
        if !matches!(kind, IndexKind::FullText(_)) {
            assert!(created["KindDescription"]["Fields"].is_array());
        }
        let expected = serde_json::to_value(IndexDescription {
            name: "by_field".into(),
            id: 0,
            fields,
            unique,
            kind: Some(kind),
            auto_generated: false,
        })
        .unwrap();
        let Json(scoped) = go_list_indexes(
            State(state.clone()),
            ExtractIdentity::anonymous(),
            HeaderMap::new(),
            Path("Book".into()),
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(scoped).unwrap()[0]["Description"],
            expected
        );
        let Json(all) =
            go_list_all_indexes(State(state), ExtractIdentity::anonymous(), HeaderMap::new())
                .await
                .unwrap();
        assert_eq!(
            serde_json::to_value(all).unwrap()["Book"][0]["Description"],
            expected
        );
    }
}
