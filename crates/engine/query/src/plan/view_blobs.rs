//! Gives each Blob of a view's source row the members the source query selects,
//! before the row is finished, renamed or fed to a lens.

use async_trait::async_trait;
use serde_json::Value as JsonValue;

use crate::document::{project_blob_partial, BlobBytes, BlobRead, DocumentMapping};
use crate::error::Result;
use crate::planner::{Doc, ExecInfo, PlanNode};

pub(crate) struct ViewBlobsNode {
    source: Box<dyn PlanNode>,
    mapping: DocumentMapping,
    blobs: Vec<(usize, BlobRead)>,
    is_lensed: bool,
    current_doc: Doc,
}

impl ViewBlobsNode {
    pub(crate) fn wrap(
        source: Box<dyn PlanNode>,
        mapping: &DocumentMapping,
        is_lensed: bool,
    ) -> Box<dyn PlanNode> {
        if mapping.render_keys.iter().all(|key| key.blob.is_none()) {
            return source;
        }
        let mut blobs: Vec<(usize, BlobRead)> = Vec::new();
        // Nothing above may read a Blob of this row a second time.
        let mut mapping = mapping.clone();
        for render_key in &mut mapping.render_keys {
            let Some(read) = render_key.blob.take() else {
                continue;
            };
            if is_lensed && !matches!(read.bytes, Some(BlobBytes::Slice(_))) {
                continue;
            }
            let read = BlobRead {
                hash: read.hash || is_lensed,
                size: read.size || is_lensed,
                // The cap is the reader's: one that asks only for the hash must not meet it.
                cap: 0,
                ..read
            };
            match blobs
                .iter_mut()
                .find(|(index, _)| *index == render_key.index)
            {
                Some((_, last)) => *last = read,
                None => blobs.push((render_key.index, read)),
            }
        }
        Box::new(Self {
            source,
            mapping,
            blobs,
            is_lensed,
            current_doc: Doc::default(),
        })
    }

    fn read(&self, mut doc: Doc) -> Result<Doc> {
        for (index, read) in &self.blobs {
            let Some(value) = doc.get(*index).cloned() else {
                continue;
            };
            let (mut projected, refusal) = project_blob_partial(&value, read, doc.blob_doc_id());
            if let (Some(_), Some(members)) = (&refusal, projected.as_object_mut()) {
                // Marks the bytes as refused, so the view's own read adds no second error.
                members.entry("bytes").or_insert(JsonValue::Null);
            }
            doc.set(*index, projected);
            if !self.is_lensed {
                doc.refuse(*index, refusal);
            } else if let Some(refusal) = refusal {
                return Err(refusal.into());
            }
        }
        Ok(doc)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for ViewBlobsNode {
    async fn init(&mut self) -> Result<()> {
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        if !self.source.next().await? {
            return Ok(false);
        }
        let doc = self.source.take_value();
        self.current_doc = self.read(doc)?;
        Ok(true)
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    fn take_value(&mut self) -> Doc {
        std::mem::take(&mut self.current_doc)
    }

    async fn close(&mut self) -> Result<()> {
        self.source.close().await
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.source.as_ref())
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.mapping
    }

    fn kind(&self) -> &'static str {
        self.source.kind()
    }

    fn explain(&self) -> JsonValue {
        self.source.explain()
    }

    fn explain_debug(&self) -> JsonValue {
        self.source.explain_debug()
    }

    fn explain_execute(&self) -> JsonValue {
        self.source.explain_execute()
    }

    fn exec_info(&self) -> ExecInfo {
        self.source.exec_info()
    }
}
