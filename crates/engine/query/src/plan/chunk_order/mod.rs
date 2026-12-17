//! Reading a chunked text in order: the chunks around a chunk, and a page of
//! the text read a chunk at a time.
//!
//! A chunk stores no position, so its place in its parent's current text is
//! derived by cutting that text with the field's settings. Every read here uses
//! the same cut, so the order two reads report is the order the splitter gives.

mod places;
mod token;

pub(crate) use places::{places_of, Placed};
pub(crate) use token::PageToken;

use std::sync::Arc;

use async_trait::async_trait;
use chunk_split::hash::text_hash;
use document::{Document, NormalValue};
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{ChunkedField, CollectionVersion, CHUNK_HASH_FIELD, CHUNK_SOURCE_ID_FIELD};
use serde_json::{json, Value as JsonValue};

use super::chunk_gate::get_projected;
use super::chunk_once::{all_copies, source_index};
use super::chunk_parent::{chunk_fields, parent_fields, splitter, ChunkFields};
use super::chunk_read::ChunkReadCheck;
use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::fetcher::DocFetcher;
use crate::mapper::{
    ChunkContext, ChunkPage, ChunkPageDirection, CHUNK_CONTEXT_FIELD, CHUNK_PAGE_FIELD,
};
use crate::planner::{Doc as PlanDoc, ExecInfo, PlanNode};

/// Adds the `context` and `page` selections of a chunk read to each row.
///
/// A row's chunk is found in its parent's current text, so an edit is answered
/// with the text the reader has now rather than a stored order.
pub(crate) struct ChunkOrderNode {
    source: Box<dyn PlanNode>,
    mapping: DocumentMapping,
    chunks: CollectionVersion,
    parent: CollectionVersion,
    chunked: ChunkedField,
    /// The single parent the query's filter names.
    parent_id: String,
    context: Option<ChunkContext>,
    page: Option<ChunkPage>,
    context_index: Option<usize>,
    page_index: Option<usize>,
    /// Where a row's chunk hash sits, when the query selected it.
    hash_index: Option<usize>,
    check: ChunkReadCheck,
    fetcher: Arc<dyn DocFetcher>,
    /// The parent's cut, read once and shared by every row.
    cut: Option<Arc<Vec<Placed>>>,
    /// The digest of the text the cut was made from, for a page token.
    cut_text: Option<String>,
    /// The page every row shows: one read answers all of them.
    page_cache: Option<JsonValue>,
    current: PlanDoc,
    exec_info: ExecInfo,
}

impl ChunkOrderNode {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        source: Box<dyn PlanNode>,
        mapping: DocumentMapping,
        chunks: &CollectionVersion,
        parent: &CollectionVersion,
        chunked: ChunkedField,
        parent_id: String,
        context: Option<ChunkContext>,
        page: Option<ChunkPage>,
        check: ChunkReadCheck,
        fetcher: Arc<dyn DocFetcher>,
    ) -> Self {
        let context_index = context
            .as_ref()
            .and_then(|_| mapping.try_find_index_from_render_key(CHUNK_CONTEXT_FIELD));
        let page_index = page
            .as_ref()
            .and_then(|_| mapping.try_find_index_from_render_key(CHUNK_PAGE_FIELD));
        let hash_index = mapping.first_index_of_name(CHUNK_HASH_FIELD);
        Self {
            source,
            mapping,
            chunks: chunks.clone(),
            parent: parent.clone(),
            chunked,
            parent_id,
            context,
            page,
            context_index,
            page_index,
            hash_index,
            check,
            fetcher,
            cut: None,
            cut_text: None,
            page_cache: None,
            current: PlanDoc::default(),
            exec_info: ExecInfo::default(),
        }
    }

    /// The parent's current text cut into its chunks, or `None` when the parent
    /// cannot be read.
    async fn cut(&mut self) -> Result<Option<Arc<Vec<Placed>>>> {
        if let Some(cut) = &self.cut {
            return Ok(Some(Arc::clone(cut)));
        }
        let found = get_projected(
            self.fetcher.as_ref(),
            &self.parent.name,
            &self.parent_id,
            &parent_fields(&self.chunked),
        )
        .await?;
        let Some(parent) = found.filter(|parent| !parent.is_deleted()) else {
            return Ok(None);
        };
        let Some(text) = parent
            .get(&self.chunked.field_name)
            .and_then(NormalValue::as_str)
        else {
            return Ok(None);
        };
        let config = match splitter(&self.chunked) {
            Ok(config) => config,
            Err(_) => return Ok(None),
        };
        let cut = Arc::new(places::places(text, &config));
        self.cut_text = Some(text_hash(text));
        self.cut = Some(Arc::clone(&cut));
        Ok(Some(cut))
    }

    /// The DocID of the copy of each of `hashes` this reader is shown.
    async fn shown(
        &mut self,
        hashes: &RapidHashSet<String>,
    ) -> Result<RapidHashMap<String, String>> {
        let mut shown = RapidHashMap::default();
        if hashes.is_empty() {
            return Ok(shown);
        }
        let copies = all_copies(
            self.fetcher.as_ref(),
            &self.chunks.name,
            source_index(&self.chunks).as_deref(),
            &self.parent_id,
        )
        .await?;
        let candidates: Vec<String> = match &copies {
            Some(copies) => hashes
                .iter()
                .filter_map(|hash| copies.get(hash.as_str()))
                .flat_map(|ids| ids.iter().map(ToString::to_string))
                .collect(),
            None => hashes.iter().cloned().collect(),
        };
        if candidates.is_empty() {
            return Ok(shown);
        }
        let found = match self
            .fetcher
            .get_by_ids_projected(&self.chunks.name, &candidates, &chunk_fields())
            .await?
        {
            Some(found) => found,
            None => {
                self.fetcher
                    .get_by_ids(&self.chunks.name, &candidates)
                    .await?
            }
        };
        let mut docs: Vec<Document> = found
            .into_docs()
            .into_iter()
            .filter(|doc| !doc.is_deleted())
            .collect();
        docs.sort_by_cached_key(|doc| doc.id().map(ToString::to_string));
        for doc in docs {
            let Some(fields) = ChunkFields::from_document(&doc) else {
                continue;
            };
            if fields.parent_id != self.parent_id {
                continue;
            }
            let Some(hash) = fields.verified_hash().map(str::to_owned) else {
                continue;
            };
            if !hashes.contains(&hash) || shown.contains_key(&hash) {
                continue;
            }
            let Some(id) = doc.id().map(ToString::to_string) else {
                continue;
            };
            if self.check.allows(&id, Some(fields)).await? {
                shown.insert(hash, id);
            }
        }
        Ok(shown)
    }

    /// The chunks around each place the row's chunk appears, one set per place.
    async fn context_value(&mut self, cut: &[Placed], hash: &str) -> Result<JsonValue> {
        let Some(context) = self.context else {
            return Ok(JsonValue::Null);
        };
        let spans: Vec<(usize, usize, usize)> = places_of(cut, hash)
            .into_iter()
            .map(|place| {
                let before = place.saturating_sub(context.before);
                let after = (place + context.after).min(cut.len().saturating_sub(1));
                (place, before, after)
            })
            .collect();
        if spans.is_empty() {
            return Ok(JsonValue::Array(Vec::new()));
        }
        let wanted: RapidHashSet<String> = spans
            .iter()
            .flat_map(|(_, before, after)| cut[*before..=*after].iter())
            .map(|chunk| chunk.hash.clone())
            .collect();
        let shown = self.shown(&wanted).await?;
        let mut items = Vec::new();
        for (place, before, after) in spans {
            for (at, chunk) in (before..=after).zip(&cut[before..=after]) {
                if !shown.contains_key(&chunk.hash) {
                    continue;
                }
                items.push(json!({
                    "place": place,
                    "offset": at as i64 - place as i64,
                    "text": chunk.text,
                }));
            }
        }
        Ok(JsonValue::Array(items))
    }

    /// The place a page starts at, from the chunk it names or from the token it
    /// continues, and the way it reads.
    async fn page_start(&mut self, cut: &[Placed]) -> Result<(Option<i64>, ChunkPageDirection)> {
        let Some(page) = self.page.clone() else {
            return Ok((None, ChunkPageDirection::Forward));
        };
        if let Some(from) = &page.from {
            let found = get_projected(
                self.fetcher.as_ref(),
                &self.chunks.name,
                from,
                &chunk_fields(),
            )
            .await?;
            let Some(fields) = found.as_ref().and_then(ChunkFields::from_document) else {
                return Ok((None, page.direction));
            };
            if fields.parent_id != self.parent_id {
                return Ok((None, page.direction));
            }
            let Some(hash) = fields.verified_hash().map(str::to_owned) else {
                return Ok((None, page.direction));
            };
            let mut wanted = RapidHashSet::default();
            wanted.insert(hash.clone());
            if !self.shown(&wanted).await?.contains_key(&hash) {
                return Ok((None, page.direction));
            }
            let place = places_of(cut, &hash)
                .first()
                .map(|place| *place as i64)
                .ok_or_else(|| QueryError::ChunkPageTokenStale {
                    collection: self.parent.name.clone(),
                    field: self.chunked.field_name.clone(),
                })?;
            let start = match page.direction {
                ChunkPageDirection::Forward => place,
                ChunkPageDirection::Backward => place - 1,
            };
            return Ok((Some(start), page.direction));
        }
        let Some(token) = &page.token else {
            let start = match page.direction {
                ChunkPageDirection::Forward => 0,
                ChunkPageDirection::Backward => cut.len() as i64 - 1,
            };
            return Ok((Some(start), page.direction));
        };
        let token = PageToken::decode(token)?;
        let stale = || QueryError::ChunkPageTokenStale {
            collection: self.parent.name.clone(),
            field: self.chunked.field_name.clone(),
        };
        if token.parent != self.parent_id || token.field != self.chunked.field_name {
            return Err(stale());
        }
        if Some(&token.text) != self.cut_text.as_ref() {
            return Err(stale());
        }
        // A token reads on the way it was made for, whatever direction the query repeats.
        let direction = token.page_direction().ok_or_else(|| {
            QueryError::ChunkOrder("direction must be FORWARD or BACKWARD".to_string())
        })?;
        Ok((Some(token.next), direction))
    }

    /// The page of the parent's text, in the order its direction reads.
    async fn page_value(&mut self, cut: &[Placed]) -> Result<JsonValue> {
        if let Some(value) = &self.page_cache {
            return Ok(value.clone());
        }
        let Some(page) = self.page.clone() else {
            return Ok(JsonValue::Null);
        };
        let (start, direction) = self.page_start(cut).await?;
        let limit = page.limit as i64;
        let len = cut.len() as i64;
        let items_at: Vec<usize> = match (start, direction) {
            (Some(start), ChunkPageDirection::Forward) if start < len => {
                let end = (start + limit).min(len);
                (start.max(0)..end).map(|at| at as usize).collect()
            }
            (Some(start), ChunkPageDirection::Backward) if start >= 0 => {
                let end = (start - limit + 1).max(0);
                (end..=start.min(len - 1))
                    .rev()
                    .map(|at| at as usize)
                    .collect()
            }
            _ => Vec::new(),
        };
        let next = match direction {
            ChunkPageDirection::Forward => start.map(|start| start + limit),
            ChunkPageDirection::Backward => start.map(|start| start - limit),
        }
        .filter(|next| *next >= 0 && *next < len);
        let wanted: RapidHashSet<String> =
            items_at.iter().map(|at| cut[*at].hash.clone()).collect();
        let shown = self.shown(&wanted).await?;
        let mut items = Vec::new();
        let mut last = None;
        for at in &items_at {
            let chunk = &cut[*at];
            if !shown.contains_key(&chunk.hash) {
                continue;
            }
            items.push(json!({ "text": chunk.text, "token": JsonValue::Null }));
            last = Some(chunk.hash.clone());
        }
        if let (Some(next), Some(last)) = (next, last) {
            let token = PageToken::new(
                &self.parent_id,
                &self.chunked.field_name,
                direction,
                next,
                self.cut_text.as_deref().unwrap_or_default(),
                &last,
            );
            if let Some(JsonValue::Object(item)) = items.last_mut() {
                item.insert("token".to_string(), JsonValue::String(token.encode()));
            }
        }
        let value = JsonValue::Array(items);
        self.page_cache = Some(value.clone());
        Ok(value)
    }

    /// The hash of the chunk a row stands for.
    async fn row_hash(&mut self, doc: &PlanDoc) -> Result<Option<String>> {
        if let Some(hash) = self
            .hash_index
            .and_then(|index| doc.get(index))
            .and_then(JsonValue::as_str)
        {
            return Ok(Some(hash.to_owned()));
        }
        let Some(id) = doc.doc_id() else {
            return Ok(None);
        };
        let found = get_projected(
            self.fetcher.as_ref(),
            &self.chunks.name,
            id,
            &chunk_fields(),
        )
        .await?;
        Ok(found
            .as_ref()
            .and_then(ChunkFields::from_document)
            .filter(|fields| fields.parent_id == self.parent_id)
            .and_then(|fields| fields.verified_hash().map(str::to_owned)))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for ChunkOrderNode {
    async fn init(&mut self) -> Result<()> {
        self.exec_info = ExecInfo::default();
        self.cut = None;
        self.cut_text = None;
        self.page_cache = None;
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        self.exec_info.iterations += 1;
        if !self.source.next().await? {
            return Ok(false);
        }
        let mut doc = self.source.value().deep_clone();
        let cut = self.cut().await?;
        if let Some(index) = self.context_index {
            let value = match (cut.as_ref(), self.row_hash(&doc).await?) {
                (Some(cut), Some(hash)) => self.context_value(cut, &hash).await?,
                _ => JsonValue::Array(Vec::new()),
            };
            doc.set(index, value);
        }
        if let Some(index) = self.page_index {
            let value = match cut.as_ref() {
                Some(cut) => self.page_value(cut).await?,
                None => JsonValue::Array(Vec::new()),
            };
            doc.set(index, value);
        }
        self.current = doc;
        Ok(true)
    }

    fn value(&self) -> &PlanDoc {
        &self.current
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
        "chunkOrderNode"
    }

    fn exec_info(&self) -> ExecInfo {
        self.exec_info.clone()
    }

    fn explain_inner(&self) -> JsonValue {
        let mut obj = serde_json::Map::new();
        if let Some(source) = self.source() {
            if let Some(child) = source.explain().as_object() {
                for (key, value) in child {
                    obj.insert(key.clone(), value.clone());
                }
            }
        }
        obj.insert(
            "chunkOrderNode".to_string(),
            json!({
                "collection": self.chunks.name,
                "sourceCollection": self.parent.name,
                "field": self.chunked.field_name,
                "source": self.parent_id,
            }),
        );
        JsonValue::Object(obj)
    }
}

/// The single parent a `context` or `page` selection reads, when the query's
/// filter names exactly one.
pub(crate) fn single_source(filter: Option<&crate::mapper::Filter>) -> Option<String> {
    let filter = filter?;
    if filter.conditions().len() != 1 {
        return None;
    }
    let condition = filter
        .conditions()
        .get(CHUNK_SOURCE_ID_FIELD)?
        .as_object()?;
    if condition.len() != 1 {
        return None;
    }
    condition.get("_eq")?.as_str().map(str::to_owned)
}
