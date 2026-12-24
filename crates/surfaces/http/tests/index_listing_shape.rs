use std::sync::Arc;

use acp::{LocalDocumentACP, MemoryAcpStore};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use db::client::wire::{CreateIndexBody, IndexedFieldBody};
use db::{DbClient, DbTransactionRegistry, DB};
use defra_http::handlers::index::{go_create_index, go_list_all_indexes, go_list_indexes};
use defra_http::identity_extractor::ExtractIdentity;
use defra_http::mock::MockQueryExecutor;
use defra_http::router::AppStateBuilder;
use schema::{IndexDescription, IndexKind, IndexedFieldDescription};
use storage::RegolithStore;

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
        let name = match kind {
            IndexKind::FullText(_) => "__fulltext__:field",
            _ => "by_field",
        };
        let fields = vec![IndexedFieldDescription {
            name: "field".into(),
            descending: unique,
        }];
        let field_type = match kind {
            IndexKind::Vector(_) => "[Float32!]",
            _ => "String",
        };
        let database = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        database
            .add_collection(
                &defra_core::RequestContext::ambient(),
                &format!("type Book {{ field: {field_type} }}"),
            )
            .await
            .unwrap();
        let client = DbClient::new(
            Arc::new(DbTransactionRegistry::new(database)),
            Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()))),
            query::QueryLimits::default(),
        );
        let state = AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
            .with_client(Arc::new(client))
            .build();
        let request = CreateIndexBody {
            name: Some(name.into()),
            fields: vec![IndexedFieldBody {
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
        let is_vector = matches!(kind, IndexKind::Vector(_));
        let mut expected = serde_json::to_value(IndexDescription {
            name: name.into(),
            id: created["ID"].as_u64().unwrap() as u32,
            fields,
            unique,
            kind: Some(kind),
            auto_generated: false,
        })
        .unwrap();
        // The store fills in the algorithm's defaults the request left out.
        if is_vector {
            expected["KindDescription"]["HNSW"] = created["KindDescription"]["HNSW"].clone();
        }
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
