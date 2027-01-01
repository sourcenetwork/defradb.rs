use super::*;
use blockstore::DefraBlockstore;
use serde_json::json;
use storage::RegolithStore;

fn view() -> CollectionVersion {
    let name = FieldDescription::new(
        "1",
        "name",
        FieldKind::Scalar(ScalarKind::String),
        CType::LwwRegister,
    );
    let mut version = CollectionVersion::new("User", "v", "c", vec![name]);
    version.query = Some(schema::QuerySource::new(json!({})));
    version
}

#[test]
fn omitted_settings_clear_an_earlier_import() {
    let mut version = view();
    version.view_storage = ViewStorage::Materialized;
    version.is_embedded_only = true;
    version.fields[0].default_value = Some(json!("old"));
    version.fields[0].size = 2;
    version
        .vector_embeddings
        .push(schema::VectorEmbeddingDescription {
            field_name: "vector".into(),
            fields: vec!["name".into()],
            model: "m".into(),
            provider: "ollama".into(),
            template: String::new(),
            url: String::new(),
            max_tokens: None,
        });
    assert!(apply_metadata(&mut version, &Carried::default()).unwrap());
    assert!(version.view_storage == ViewStorage::OnDemand && !version.is_embedded_only);
    assert_eq!(version.vector_embeddings.len(), 1);
    let clear = Carried {
        vector_embeddings: Some(Vec::new()),
        ..Default::default()
    };
    assert!(apply_metadata(&mut version, &clear).unwrap());
    assert!(version.vector_embeddings.is_empty());
    assert_eq!(version.fields[0].default_value, None);
    assert_eq!(version.fields[0].size, 0);
    assert!(!apply_metadata(&mut version, &Carried::default()).unwrap());
}

#[test]
fn invalid_metadata_is_refused_before_serving() {
    for (name, value, reason) in [
        ("missing", "1", "the backup's version holds metadata for field missing, which the version this node restored does not"),
        ("name", "{", "field name default value is not JSON:"),
        ("name", "null", "invalid default: field name cannot be null"),
        ("name", "{}", "invalid default:"),
    ] {
        let carried = Carried {
            field_metadata: vec![FieldMetadata {name: name.into(), default_value: Some(value.into()), size: 0}],
            ..Default::default()
        };
        let error = apply_metadata(&mut view(), &carried).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
}

#[test]
fn invalid_transform_ids_and_wrong_blocks_are_refused() {
    let error = transform_cid("bad", "v").unwrap_err();
    assert!(error
        .to_string()
        .contains("view transform bad on version v is not a CID:"));
    let expected = car::record_cid(b"expected").unwrap();
    let actual = car::record_cid(b"wrong").unwrap();
    let error = verified_config(b"wrong", &expected, "v").unwrap_err();
    assert!(error.to_string().contains(&format!(
        "view transform {expected} on version v rebuilds as {actual}, not the CID its block names"
    )));
}

async fn put<T>(store: &dyn Blockstore, value: T) -> Cid
where
    T: serde::Serialize,
{
    let bytes = serde_ipld_dagcbor::to_vec(&value).unwrap();
    let id = car::record_cid(&bytes).unwrap();
    store.put(&id, &bytes).await.unwrap();
    id
}

#[test]
fn go_transform_keeps_its_wire_id_and_joins_both_chunk_shapes() {
    workers::block_on(async {
        let db = Arc::new(
            DB::from_arc_with_options(
                Arc::new(RegolithStore::in_memory().unwrap()),
                crate::DbOptions::new().with_development(true),
            )
            .unwrap(),
        );
        let store = DefraBlockstore::new(Arc::clone(db.store()), false);
        let first = put(
            &store,
            LensWasmBlock::Direct {
                wasm_bytes: vec![0, 97],
            },
        )
        .await;
        let last = put(&store, Ipld::Bytes(vec![115, 109])).await;
        let lens = put(
            &store,
            LensWasmBlock::Chunked {
                chunks: vec![first, last],
            },
        )
        .await;
        let module = put(
            &store,
            LensModuleBlock {
                inverse: false,
                lens,
                arguments: vec![defra_core::LensKeyValue {
                    key: "limit".into(),
                    value: "1e5".into(),
                }],
            },
        )
        .await;
        let id = put(
            &store,
            LensConfigBlock {
                modules: vec![module],
            },
        )
        .await;
        let config = view_lens_config(&store, &id, "v").await.unwrap();
        assert_eq!(config.lenses[0].module.as_deref(), Some(&b"\0asm"[..]));
        assert_eq!(
            config.lenses[0].arguments.as_ref().unwrap()["limit"].as_f64(),
            Some(100000.0)
        );
        register_view_transforms(
            &db,
            &store,
            &RequestContext::ambient(),
            &[("v".into(), id.to_string())],
        )
        .await
        .unwrap();
        assert!(db
            .lens_store()
            .has_transform(&lens::TransformId::new(id.to_string())));
    })
    .expect("run transform restore on a worker");
}
