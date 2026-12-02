use async_trait::async_trait;
use serde_json::json;

use super::*;

/// A plan node that yields fixed documents.
struct Rows {
    docs: Vec<Doc>,
    next: usize,
    mapping: DocumentMapping,
}

impl Rows {
    fn new(keys: &[&str]) -> Self {
        let docs = keys
            .iter()
            .map(|key| {
                let mut doc = Doc::new(1);
                doc.set(0, json!(key));
                doc
            })
            .collect();
        Self {
            docs,
            next: 0,
            mapping: DocumentMapping::default(),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for Rows {
    async fn init(&mut self) -> Result<()> {
        self.next = 0;
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        self.next += 1;
        Ok(self.next <= self.docs.len())
    }

    fn value(&self) -> &Doc {
        &self.docs[self.next - 1]
    }

    async fn close(&mut self) -> Result<()> {
        Ok(())
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        None
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.mapping
    }

    fn kind(&self) -> &'static str {
        "rows"
    }
}

fn join(targets: &[&str], max_rows: usize) -> GeneralJoinNode {
    GeneralJoinNode::new(
        Box::new(Rows::new(&["k"])),
        Box::new(Rows::new(targets)),
        DocumentMapping::default(),
        DocumentMapping::default(),
        GeneralJoinFields {
            parent_field_indices: vec![0],
            child_field_indices: vec![0],
            child_limit: None,
            child_offset: 0,
            output_index: 1,
            max_rows,
        },
    )
}

#[test]
fn a_target_selection_over_the_cap_is_refused() {
    workers::block_on(async {
        let error = join(&["k", "k", "k"], 2)
            .init()
            .await
            .expect_err("three target documents pass a cap of two");
        assert_eq!(error.to_string(), join_cap_error(2).to_string());
        assert!(
            error.to_string().contains("narrow the target selection"),
            "{error}"
        );
    })
    .unwrap();
}

#[test]
fn a_target_selection_at_the_cap_joins() {
    workers::block_on(async {
        let mut node = join(&["k", "k"], 2);
        node.init().await.unwrap();
        node.start().await.unwrap();
        assert!(node.next().await.unwrap());
        assert_eq!(
            node.value()
                .get(1)
                .and_then(|children| children.as_array())
                .map(Vec::len),
            Some(2)
        );
    })
    .unwrap();
}
