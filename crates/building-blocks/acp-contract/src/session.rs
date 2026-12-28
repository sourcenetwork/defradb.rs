//! Per-query read-authorization session contract and bitmask types.

use std::sync::Arc;

use async_trait::async_trait;
use defra_core::thread_bounds::{MaybeSend, MaybeSendSync};

use crate::bitmask::{clear_mask, get_bit, set_all_bits, set_bit, words_for};
use crate::error::{ReadAccessError, ReadAccessResult};
use crate::identity::Identity;

/// Request scope binding a [`ReadAccessSession`] once per query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadAccessScope {
    pub identity: Identity,
    pub policy_id: String,
    pub resource_name: String,
    pub collection_id: String,
    pub is_branchable: bool,
    pub dac_bypass: bool,
    pub strict: bool,
    /// `true` when the scan runs on a read-only snapshot (unvalidated ACP reads);
    /// `false` inside an explicit read-write transaction (SSI-validated ACP reads).
    pub read_only: bool,
    /// `true` when the query scans the full collection with no selective filter or
    /// `LIMIT` (e.g., `COUNT(*)`, `SUM`, `GROUP BY`, unfiltered `SELECT`), allowing
    /// backends to amortize authorization with a single sequential visibility pass.
    pub full_scan_hint: bool,
}

/// One candidate document in a batch bitmask evaluation.
///
/// `short_id` is always available from storage scans; `doc_id` is provided when
/// already resolved or required by a string-keyed backend.
#[derive(Debug, Clone, Copy)]
pub struct AccessCandidate<'a> {
    pub short_id: u64,
    pub doc_id: Option<&'a str>,
}

/// Snapshot-bound visibility mask over dense `short_id: u64` document identifiers.
///
/// Enables pre-decode `RowPage` masking and O(1) bitwise filtering on 500k+ doc scans.
pub trait ShortIdMask: MaybeSendSync {
    /// Populate LSB-first `out_mask` for `short_ids` (`bit i == 1` means readable).
    /// `out_mask` must have length at least `words_for(short_ids.len())`.
    ///
    /// Implementers must explicitly define every bit `0..short_ids.len()` (and clear any
    /// trailing bits in the final word beyond `short_ids.len()`) without assuming `out_mask`
    /// arrives zeroed.
    fn mask_short_ids(&self, short_ids: &[u64], out_mask: &mut [u64]);

    /// Optional hint of how many documents are allowed in this collection.
    fn cardinality_hint(&self) -> Option<u64> {
        None
    }
}

/// Maximum `max_id - min_id` span allowed for [`DenseShortIdMask`] (16M bits = 2 MiB).
pub const MAX_DENSE_SHORT_ID_SPAN: u64 = 16 * 1024 * 1024;

/// Simple dense bitset [`ShortIdMask`] backed by LSB-first `u64` words offset from `base_short_id`.
#[derive(Debug, Clone)]
pub struct DenseShortIdMask {
    base_short_id: u64,
    span: u64,
    words: Vec<u64>,
    cardinality: u64,
}

impl DenseShortIdMask {
    /// Build a dense mask from a sorted or unsorted slice of allowed `short_id`s,
    /// returning `None` if the ID span exceeds [`MAX_DENSE_SHORT_ID_SPAN`] or `usize::MAX`.
    pub fn try_from_allowed_short_ids(short_ids: &[u64]) -> Option<Self> {
        let (&min_id, &max_id) = match (short_ids.iter().min(), short_ids.iter().max()) {
            (Some(lo), Some(hi)) => (lo, hi),
            _ => {
                return Some(Self {
                    base_short_id: 0,
                    span: 0,
                    words: Vec::new(),
                    cardinality: 0,
                });
            }
        };
        let span = max_id.checked_sub(min_id)?.checked_add(1)?;
        if span > MAX_DENSE_SHORT_ID_SPAN {
            return None;
        }
        let len = usize::try_from(span).ok()?;
        let mut words = vec![0u64; words_for(len)];
        for &id in short_ids {
            let off = usize::try_from(id - min_id).ok()?;
            set_bit(&mut words, off);
        }
        let cardinality = words.iter().map(|w| w.count_ones() as u64).sum();
        Some(Self {
            base_short_id: min_id,
            span,
            words,
            cardinality,
        })
    }

    #[inline]
    pub fn contains(&self, short_id: u64) -> bool {
        let Some(off) = short_id.checked_sub(self.base_short_id) else {
            return false;
        };
        if off >= self.span {
            return false;
        }
        let Ok(idx) = usize::try_from(off) else {
            return false;
        };
        let word_idx = idx / 64;
        self.words
            .get(word_idx)
            .is_some_and(|w| ((w >> (idx % 64)) & 1) != 0)
    }
}

impl ShortIdMask for DenseShortIdMask {
    fn mask_short_ids(&self, short_ids: &[u64], out_mask: &mut [u64]) {
        clear_mask(out_mask, short_ids.len());
        for (i, &sid) in short_ids.iter().enumerate() {
            if self.contains(sid) {
                set_bit(out_mask, i);
            }
        }
    }

    fn cardinality_hint(&self) -> Option<u64> {
        Some(self.cardinality)
    }
}

/// Query-start classification produced by [`ReadAccessSession::plan`].
#[non_exhaustive]
pub enum AccessPlan {
    /// Every document in this collection is readable by this caller (`dac_bypass`,
    /// unpolicied collection, or collection-wide wildcard grant).
    AllowAll,
    /// No document in this collection is readable by this caller.
    DenyAll,
    /// Pre-resolved visibility mask over `short_id: u64` for pre-decode `MaskedPage` execution.
    ShortIdBitset(Arc<dyn ShortIdMask>),
    /// Evaluate surviving candidate pages on demand via [`ReadAccessSession::evaluate_mask`].
    FilterPages,
}

/// Per-query, snapshot-bound read-authorization evaluator.
///
/// Created once per query so policy loading, relationship evaluation caches,
/// branchable collection checks, and MVCC snapshot binding are amortized across
/// every page of the scan.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait ReadAccessSession: MaybeSend {
    /// Classify read access up front before scanning pages.
    async fn plan(&mut self) -> ReadAccessResult<AccessPlan>;

    /// Whether `evaluate_mask` requires `AccessCandidate::doc_id` to be populated.
    /// Backends keyed solely by `short_id` return `false` to skip `short_id -> doc_id` lookups.
    fn requires_doc_ids(&self) -> bool {
        true
    }

    /// Evaluate read access for `candidates`, writing LSB-first bits into `out_mask`.
    /// `out_mask.len()` must be at least `words_for(candidates.len())`.
    ///
    /// Bit `i == 1` grants read access to `candidates[i]`; bit `i == 0` hides it.
    /// Implementers must explicitly define every bit `0..candidates.len()` (and clear any
    /// trailing bits in the final word beyond `candidates.len()`) without assuming `out_mask`
    /// arrives zeroed.
    async fn evaluate_mask(
        &mut self,
        candidates: &[AccessCandidate<'_>],
        out_mask: &mut [u64],
    ) -> ReadAccessResult<()>;

    /// Convenience single-document check backed by [`Self::evaluate_mask`].
    async fn allows_one(&mut self, short_id: u64, doc_id: Option<&str>) -> ReadAccessResult<bool> {
        let mut word = [0u64; 1];
        self.evaluate_mask(&[AccessCandidate { short_id, doc_id }], &mut word)
            .await?;
        Ok(get_bit(&word, 0))
    }
}

/// Trivial session allowing every document without I/O.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllSession;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ReadAccessSession for AllowAllSession {
    async fn plan(&mut self) -> ReadAccessResult<AccessPlan> {
        Ok(AccessPlan::AllowAll)
    }

    fn requires_doc_ids(&self) -> bool {
        false
    }

    async fn evaluate_mask(
        &mut self,
        candidates: &[AccessCandidate<'_>],
        out_mask: &mut [u64],
    ) -> ReadAccessResult<()> {
        if out_mask.len() < words_for(candidates.len()) {
            return Err(ReadAccessError::Internal(
                "access mask buffer too small".into(),
            ));
        }
        set_all_bits(out_mask, candidates.len());
        Ok(())
    }
}

/// Trivial session denying every document without I/O.
#[derive(Debug, Default, Clone, Copy)]
pub struct DenyAllSession;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ReadAccessSession for DenyAllSession {
    async fn plan(&mut self) -> ReadAccessResult<AccessPlan> {
        Ok(AccessPlan::DenyAll)
    }

    fn requires_doc_ids(&self) -> bool {
        false
    }

    async fn evaluate_mask(
        &mut self,
        candidates: &[AccessCandidate<'_>],
        out_mask: &mut [u64],
    ) -> ReadAccessResult<()> {
        if out_mask.len() < words_for(candidates.len()) {
            return Err(ReadAccessError::Internal(
                "access mask buffer too small".into(),
            ));
        }
        clear_mask(out_mask, candidates.len());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_short_id_mask_bounds_and_masking() {
        let allowed = [100u64, 163, 164, 229];
        let mask = DenseShortIdMask::try_from_allowed_short_ids(&allowed).expect("within span");
        assert_eq!(mask.cardinality_hint(), Some(4));
        for &id in &allowed {
            assert!(mask.contains(id));
        }
        assert!(!mask.contains(99));
        assert!(!mask.contains(101));
        assert!(!mask.contains(230));
        let query = [99u64, 100, 163, 164, 200, 229, 230];
        let mut out = [u64::MAX];
        mask.mask_short_ids(&query, &mut out);
        assert!(!get_bit(&out, 0));
        assert!(get_bit(&out, 1));
        assert!(get_bit(&out, 2));
        assert!(get_bit(&out, 3));
        assert!(!get_bit(&out, 4));
        assert!(get_bit(&out, 5));
        assert!(!get_bit(&out, 6));
        assert_eq!(out[0] >> query.len(), 0);

        // Span exceeding `MAX_DENSE_SHORT_ID_SPAN` returns `None`.
        assert!(
            DenseShortIdMask::try_from_allowed_short_ids(&[0, MAX_DENSE_SHORT_ID_SPAN]).is_none()
        );
    }
}
