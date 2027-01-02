//! Adding back-edges to a node's record, editing the encoded record in place
//! in either layout, and decoding it only to prune.

use super::codec;
use super::graph::decode;
use super::DiskAnn;
use crate::index::error::Result;
use crate::index::vector::quantize::{ProductQuantizer, Quantizer};
use crate::index::vector::store::{NodeId, VectorNodeStore};

/// A record a slice's back-edges rewrite, and where it goes.
pub(super) struct Patch {
    target: NodeId,
    cluster: Option<u32>,
    bytes: Vec<u8>,
}

/// Where a resident-codes node's code was found.
enum Presence {
    /// In the shared code cache, left there uncopied.
    Cached,
    /// Under its own key, kept so a prune need not read it again.
    Read(Vec<u8>),
}

impl<S> DiskAnn<S>
where
    S: VectorNodeStore,
{
    /// Adds `edges` to `target`'s record, replacing the code of an edge it
    /// already has, and prunes it back to `R` only once it passes the slack
    /// limit. A target consolidated away meanwhile is skipped.
    pub(super) async fn add_back_edges(
        &mut self,
        pq: &ProductQuantizer,
        target: NodeId,
        edges: Vec<(NodeId, Vec<u8>)>,
    ) -> Result<()> {
        match self.plan_back_edges(pq, target, edges).await? {
            Some(patch) => self.stage_patch(patch).await,
            None => Ok(()),
        }
    }

    /// Writes the record [`plan_back_edges`](Self::plan_back_edges) built.
    pub(super) async fn stage_patch(&mut self, patch: Patch) -> Result<()> {
        let key = codec::graph_key(patch.target, patch.cluster);
        self.stage_put(codec::GRAPH, &key, &patch.bytes).await
    }

    /// [`add_back_edges`](Self::add_back_edges) without the write. It reads
    /// `target`'s record and codes no patch writes, so the patches of one
    /// slice can be built in any order.
    pub(super) async fn plan_back_edges(
        &self,
        pq: &ProductQuantizer,
        target: NodeId,
        edges: Vec<(NodeId, Vec<u8>)>,
    ) -> Result<Option<Patch>> {
        if self.params.resident_codes {
            return self.plan_resident_back_edges(pq, target, edges).await;
        }
        let m = pq.code_len();
        // Most back-edges leave the record under its slack, and decoding
        // it to add one edge copies every neighbour's code.
        let key = codec::record_key(target);
        let Some(bytes) = self.store().get_aux(codec::GRAPH, &key).await? else {
            return Ok(None);
        };
        let mut bytes = bytes.to_vec();
        if codec::add_edges(&mut bytes, m, target, &edges)? > self.params.slack_limit() {
            let mut record = codec::decode_record(&bytes, m)?;
            let base = decode(pq, &record.code);
            record.neighbors = self.prune(pq, &base, std::mem::take(&mut record.neighbors));
            bytes = self.record_bytes(&record);
        }
        Ok(Some(Patch {
            target,
            cluster: None,
            bytes,
        }))
    }

    /// [`plan_back_edges`](Self::plan_back_edges) on an ids-only record. A
    /// neighbour whose code is gone was consolidated away and is dropped, as
    /// [`record`](Self::record) drops it, but only a record past the slack
    /// has its neighbours' codes copied, to prune
    /// (`proofs/lean/ResidentBackEdges.lean` `resident_eq_decoded`).
    async fn plan_resident_back_edges(
        &self,
        pq: &ProductQuantizer,
        target: NodeId,
        edges: Vec<(NodeId, Vec<u8>)>,
    ) -> Result<Option<Patch>> {
        let m = pq.code_len();
        let Some(located) = self.locate(m, target).await? else {
            return Ok(None);
        };
        let Some(code) = located.code else {
            return Ok(None);
        };
        let patch = |bytes| {
            Some(Patch {
                target,
                cluster: located.cluster,
                bytes,
            })
        };
        let ids = codec::decode_ids(&located.bytes)?;
        let mut kept = Vec::with_capacity(ids.len());
        for &id in &ids {
            if let Some(presence) = self.presence(m, id).await? {
                kept.push((id, presence));
            }
        }
        let mut bytes = if kept.len() == ids.len() {
            located.bytes.to_vec()
        } else {
            let ids: Vec<NodeId> = kept.iter().map(|(id, _)| *id).collect();
            codec::encode_id_list(&ids)
        };
        if codec::add_ids(&mut bytes, target, &edges)? <= self.params.slack_limit() {
            return Ok(patch(bytes));
        }

        let mut neighbors = Vec::with_capacity(kept.len() + edges.len());
        for (id, presence) in kept {
            if let Some(code) = self.code_of(m, id, presence).await? {
                neighbors.push((id, code));
            }
        }
        for (id, code) in edges {
            if id == target {
                continue;
            }
            match neighbors.iter_mut().find(|(n, _)| *n == id) {
                Some(edge) => edge.1 = code,
                None => neighbors.push((id, code)),
            }
        }
        let base = decode(pq, &code);
        let neighbors = self.prune(pq, &base, neighbors);
        let record = codec::Record { code, neighbors };
        Ok(patch(self.record_bytes(&record)))
    }

    /// Whether `id` has a code where [`code`](Self::code) would find it,
    /// without copying one the cache holds. A code read from its key fills
    /// the cache, as `code` fills it.
    async fn presence(&self, m: usize, id: NodeId) -> Result<Option<Presence>> {
        if let Some(written) = self.written_code(id) {
            return Ok(written.map(|(code, _)| Presence::Read(code.clone())));
        }
        let version = self.write_reads().version;
        let cache = self.cache_for(id, version);
        if cache.is_some_and(|codes| codes.contains_at(id, version)) {
            return Ok(Some(Presence::Cached));
        }
        let Some((code, cluster)) = self.stored_code(m, id).await? else {
            return Ok(None);
        };
        if let Some(codes) = cache {
            codes.insert_at(id, (code.clone(), cluster), version);
        }
        Ok(Some(Presence::Read(code)))
    }

    /// The code [`presence`](Self::presence) found.
    async fn code_of(&self, m: usize, id: NodeId, presence: Presence) -> Result<Option<Vec<u8>>> {
        match presence {
            Presence::Read(code) => Ok(Some(code)),
            Presence::Cached => Ok(self.code(m, id).await?.map(|(code, _)| code)),
        }
    }
}
