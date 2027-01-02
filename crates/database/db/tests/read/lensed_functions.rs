//! A function field runs its transform only for a read scoped to it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use document::{Document, NormalValue};
use lens::{
    LensConfig, LensDocResultStream, LensDocStream, LensModule, MemoryTransformStore, TransformId,
    TransformStore,
};
use query::function_fields::FunctionFields;
use rapidhash::RapidHashMap;

use super::apply_function_fields;

const TRANSFORM: &str = "bafyreiabmrtgxy5dgotuc53gfaamuqhlzugyeetzbuv7s3x6ufmlr5ylga";

/// A pass-through store that counts the transforms it runs.
#[derive(Default)]
struct Counting {
    inner: MemoryTransformStore,
    runs: AtomicUsize,
}

#[async_trait]
impl TransformStore for Counting {
    fn new_isolated_store(&self) -> Arc<dyn TransformStore> {
        Arc::new(MemoryTransformStore::new())
    }

    async fn add(&self, config: LensConfig) -> lens::Result<TransformId> {
        self.inner.add(config).await
    }

    async fn add_with_id(&self, id: TransformId, config: LensConfig) -> lens::Result<()> {
        self.inner.add_with_id(id, config).await
    }

    async fn list(&self) -> lens::Result<RapidHashMap<String, Vec<LensModule>>> {
        self.inner.list().await
    }

    fn transform(
        &self,
        id: &TransformId,
        docs: LensDocStream,
    ) -> lens::Result<LensDocResultStream> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.inner.transform(id, docs)
    }

    fn inverse(&self, id: &TransformId, docs: LensDocStream) -> lens::Result<LensDocResultStream> {
        self.inner.inverse(id, docs)
    }

    fn has_transform(&self, id: &TransformId) -> bool {
        self.inner.has_transform(id)
    }

    async fn remove(&self, id: &TransformId) -> lens::Result<()> {
        self.inner.remove(id).await
    }
}

fn computed(scope: FunctionFields) -> (usize, Document) {
    workers::block_on(async {
        let store = Arc::new(Counting::default());
        store
            .add_with_id(
                TransformId::new(TRANSFORM),
                LensConfig::new("v1", "v2", LensModule::from_path("copy.wasm")),
            )
            .await
            .expect("transform registers");
        let schema = Arc::new(crate::common::schema::parsed(&format!(
            r#"type Users {{ name: String score: String @function(transform: "{TRANSFORM}") }}"#
        )));
        let mut doc = Document::new(schema.clone());
        doc.set("name", NormalValue::String("Ada".into()))
            .expect("name is stored");
        let lens_store: Arc<dyn TransformStore> = store.clone();
        let doc = apply_function_fields(doc, &schema, &lens_store, &scope)
            .await
            .expect("fields compute");
        (store.runs.load(Ordering::SeqCst), doc)
    })
    .expect("the read runs")
}

#[test]
fn a_read_that_references_no_function_field_runs_no_transform() {
    assert_eq!(computed(FunctionFields::None).0, 0);
    assert_eq!(computed(FunctionFields::named(["name"])).0, 0);
}

#[test]
fn a_read_that_references_a_function_field_runs_its_transform_once() {
    let (runs, doc) = computed(FunctionFields::named(["score"]));
    assert_eq!(runs, 1);
    assert_eq!(doc.get("score"), Some(&NormalValue::Null));
}
