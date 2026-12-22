//! The store's merge operator: every value a blind merge writes, and how
//! regolith folds it.
//!
//! A database has one operator, so [`DefraMergeOperator`] serves every
//! operand kind: standalone counters and full-text statistics (sums), document
//! values (part operands, `crdt::stored`), and HNSW nodes and metadata
//! (link additions and counts, [`vector`]), head sets (per-name functions on
//! a set of heads, each name one part, [`head_set`]), and owed ACP state (four
//! counters, each one part, [`owed`]). Each operand names its
//! kind after a versioned magic, so the operator dispatches on the operand
//! itself. Base values keep their typed big-endian representation; operands
//! are never exposed as materialized values. The store installs it when it
//! opens, and its contract is checked beside it with regolith's
//! `check_merge_operator` and `check_touches`.
use std::collections::BTreeMap;

use crdt::stored::{Part, StoredDocument, StoredField, StoredParts, ValueKind};
use crdt::Crdts;
use regolith::MergeOperator;

const MAGIC: &[u8] = b"DM\x01";
const INT64: u8 = 1;
const FLOAT32: u8 = 2;
const FLOAT64: u8 = 3;
const STATS: u8 = 4;
const DOCUMENT: u8 = 5;
const VECTOR_LINKS: u8 = 6;
const VECTOR_COUNTS: u8 = 7;
const HEAD_SET: u8 = 8;
const HEAD_SET_STATE: u8 = 9;
const OWED: u8 = 10;
const DOCID_BITMAP: u8 = 11;
pub mod docid_bitmap;
pub mod head_set;
pub mod owed;
pub mod vector;

/// What every operand of `kind` starts with.
const fn header(kind: u8) -> [u8; 4] {
    [MAGIC[0], MAGIC[1], MAGIC[2], kind]
}

fn encode(kind: u8, value: &[u8]) -> Vec<u8> {
    [&header(kind), value].concat()
}

fn decode(bytes: &[u8]) -> Option<(u8, &[u8])> {
    let bytes = bytes.strip_prefix(MAGIC)?;
    Some((*bytes.first()?, &bytes[1..]))
}

/// Operands of the standalone counter values written before counters became
/// parts of the document value. No document writes them now; the operator
/// still folds them so a store keeps reading until the counter migration moves
/// them into their documents. The ACP outbox counts a node's owed changes with
/// the `i64` one (`acp::outbox`).
pub fn counter_i64(delta: i64) -> Vec<u8> {
    encode(INT64, &delta.to_be_bytes())
}
pub fn counter_f32(delta: f32) -> Vec<u8> {
    encode(FLOAT32, &delta.to_be_bytes())
}
pub fn counter_f64(delta: f64) -> Vec<u8> {
    encode(FLOAT64, &delta.to_be_bytes())
}
pub fn stats_delta(documents: i128, field_length: i128) -> Vec<u8> {
    encode(
        STATS,
        &[documents.to_be_bytes(), field_length.to_be_bytes()].concat(),
    )
}

/// Only the named fields are changed. The base must use the local value format.
pub fn document_parts(parts: &StoredDocument) -> Option<Vec<u8>> {
    parts.encode_after(&header(DOCUMENT))
}

/// [`document_parts`] of a document holding only `part`, at `id`, written
/// without building that document.
pub fn document_part(id: u32, part: Part<'_>) -> Option<Vec<u8>> {
    crdt::stored::encode_parts(&header(DOCUMENT), std::iter::once((id, part)))
}

/// The part kind a standalone counter operand of `kind` adds as.
fn legacy_counter(kind: u8) -> Option<ValueKind> {
    Some(match kind {
        INT64 => ValueKind::Int64,
        FLOAT32 => ValueKind::Float32,
        FLOAT64 => ValueKind::Float64,
        _ => return None,
    })
}

/// `value + delta` for a standalone counter, added as its part kind adds.
fn add_legacy(kind: ValueKind, value: Vec<u8>, delta: &[u8]) -> Option<Vec<u8>> {
    let state = |value| StoredField {
        name: String::new(),
        kind,
        priority: 0,
        value,
    };
    let mut sum = state(value);
    // A standalone counter adds as a counter part of its kind, which may go down.
    crdt::field::native(schema::CType::PnCounter)?.merge(&mut sum, state(delta.to_vec()))?;
    Some(sum.value)
}

/// Whether every part of `document` folds exactly, so the operand may merge
/// with its neighbours before their base is known.
fn folds_exactly(crdts: &Crdts, document: &StoredDocument) -> bool {
    document
        .fields
        .values()
        .all(|field| crdts.part(field.kind).folds_exactly(field.part()))
}

/// The operator, with the CRDT types of the node whose store it folds: a
/// document part merges by its kind's type.
#[derive(Clone, Default)]
pub struct DefraMergeOperator {
    crdts: Crdts,
}

impl DefraMergeOperator {
    pub fn new(crdts: Crdts) -> Self {
        Self { crdts }
    }

    /// Lands the run of exact operands waiting on `pending` on `document`:
    /// folds them into one, earliest first, and applies the result once.
    /// `pending` is the binary counter `full_merge` builds, each entry a fold
    /// of `2^level` neighbouring operands, the earliest at the bottom. `None`
    /// when two of them do not fold together (a name or kind clash, or a part
    /// whose merge refuses) or the result does not apply. Every part folds
    /// exactly, so any grouping gives the same result
    /// (`proofs/lean/OperandFold.lean`). The stack holds at most `log2(K) + 1`
    /// documents, so this folds `O(log K)` of them.
    fn land(
        &self,
        document: &mut StoredDocument,
        pending: &mut Vec<(u32, StoredDocument)>,
    ) -> Option<()> {
        let mut run = pending.drain(..);
        let Some((_, mut chain)) = run.next() else {
            return Some(());
        };
        for (_, later) in run {
            chain.fold(later, &self.crdts)?;
        }
        document.apply(chain, &self.crdts)
    }
}

impl MergeOperator for DefraMergeOperator {
    fn name(&self) -> &'static str {
        "defra-values-v1"
    }

    fn full_merge(&self, _key: &[u8], base: Option<&[u8]>, operands: &[&[u8]]) -> Option<Vec<u8>> {
        let Some(first) = operands.first() else {
            return base.map(<[u8]>::to_vec);
        };
        let (kind, _) = decode(first)?;
        if matches!(kind, VECTOR_LINKS | VECTOR_COUNTS) {
            return vector::full(kind, base, operands);
        }
        if kind == HEAD_SET {
            return head_set::full(base, operands);
        }
        if kind == OWED {
            return owed::full(base, operands);
        }
        if kind == DOCID_BITMAP {
            return docid_bitmap::full(base, operands);
        }
        if kind == DOCUMENT {
            // The operands are often far smaller than the base they land on,
            // and each fold of a part re-encodes its whole state. So fold a
            // run of operands among themselves first, where every part's type
            // folds exactly, and apply the result to the base once: O(K·d + S)
            // rather than O(K·S). The operands are decoded one at a time and
            // fold as a binary counter: an operand enters at level 0, and while
            // the top of the stack holds a fold of the same level, the two fold,
            // earlier on the left, one level up. A fold re-encodes its whole
            // left side, so this copies O(K log K) operand bytes where a
            // left-to-right fold copies O(K²), and it keeps at most
            // log2(K) + 1 decoded operands alive. A tagged part keeps what it
            // removes from a value in its operand, so an operand with a part
            // that does not fold exactly lands the run before it and then
            // applies on its own; `apply` settles the parts once a run lands.
            // A fold refuses only what applying the operands in turn refuses:
            // the document a run lands on holds every part the operands before
            // it hold, under the same ID, name and kind, so a clash between
            // operands is a clash with that document too. That argument leans
            // on a base, so with none the operands apply one at a time.
            //
            // The base is read in place, and only the parts an operand touches
            // are copied out of it; the rest are encoded from the base as they
            // are. A native type's merge puts a new buffer in place of its
            // state, so a native part is copied as it is. A custom type may
            // grow its state in place, so its copy has room for every operand
            // byte aimed at it. An operand part that takes the name of an
            // untouched part under another ID is refused where the value
            // encodes, as applying it to the whole base refuses it.
            let base = match base {
                Some(bytes) => Some(StoredParts::decode(bytes)?),
                None => None,
            };
            let mut touched: BTreeMap<u32, usize> = BTreeMap::new();
            for operand in operands {
                let (DOCUMENT, bytes) = decode(operand)? else {
                    return None;
                };
                for (id, part) in StoredParts::decode(bytes)?.fields {
                    *touched.entry(id).or_default() += part.value.len();
                }
            }
            let mut document = StoredDocument::default();
            for (id, part) in base.iter().flat_map(|base| &base.fields) {
                let Some(incoming) = touched.get(id) else {
                    continue;
                };
                document.fields.insert(*id, part.to_merge_state(*incoming));
            }
            let mut pending: Vec<(u32, StoredDocument)> = Vec::new();
            for operand in operands {
                let (DOCUMENT, bytes) = decode(operand)? else {
                    return None;
                };
                let mut operand = StoredDocument::decode(bytes)?;
                if base.is_none() || !folds_exactly(&self.crdts, &operand) {
                    self.land(&mut document, &mut pending)?;
                    document.apply(operand, &self.crdts)?;
                    continue;
                }
                let mut level = 0;
                while let Some((_, mut earlier)) = pending.pop_if(move |(top, _)| *top == level) {
                    earlier.fold(operand, &self.crdts)?;
                    operand = earlier;
                    level += 1;
                }
                pending.push((level, operand));
            }
            self.land(&mut document, &mut pending)?;
            let untouched = base
                .iter()
                .flat_map(|base| &base.fields)
                .filter(|(id, _)| !document.fields.contains_key(id))
                .map(|(id, part)| (*id, *part));
            let mut parts: Vec<(u32, Part<'_>)> = document
                .fields
                .iter()
                .map(|(id, field)| (*id, field.part()))
                .chain(untouched)
                .collect();
            parts.sort_unstable_by_key(|(id, _)| *id);
            return crdt::stored::encode_parts(&[], parts.into_iter());
        }

        let mut value = base.map(<[u8]>::to_vec).unwrap_or_else(|| {
            vec![
                0;
                match kind {
                    INT64 | FLOAT64 => 8,
                    FLOAT32 => 4,
                    STATS => 32,
                    _ => 0,
                }
            ]
        });
        for operand in operands {
            let (next_kind, delta) = decode(operand)?;
            if next_kind != kind {
                return None;
            }
            value = match legacy_counter(kind) {
                Some(counter) => add_legacy(counter, value, delta)?,
                None if kind == STATS => {
                    if value.len() != 32 || delta.len() != 32 {
                        return None;
                    }
                    let documents = i128::from_be_bytes(value[..16].try_into().ok()?)
                        .checked_add(i128::from_be_bytes(delta[..16].try_into().ok()?))?;
                    let length = i128::from_be_bytes(value[16..].try_into().ok()?)
                        .checked_add(i128::from_be_bytes(delta[16..].try_into().ok()?))?;
                    [documents.to_be_bytes(), length.to_be_bytes()].concat()
                }
                None => return None,
            };
        }
        Some(value)
    }

    fn touches(&self, _key: &[u8], operand: &[u8], parts: &[u32]) -> bool {
        if let Some((kind @ (VECTOR_LINKS | VECTOR_COUNTS), bytes)) = decode(operand) {
            return vector::touches(kind, bytes, parts);
        }
        if let Some((HEAD_SET, bytes)) = decode(operand) {
            return head_set::touches(bytes, parts);
        }
        if let Some((OWED, _)) = decode(operand) {
            return owed::touches(operand, parts);
        }
        if let Some((DOCID_BITMAP, _)) = decode(operand) {
            return docid_bitmap::touches();
        }
        let Some((DOCUMENT, bytes)) = decode(operand) else {
            return true;
        };
        let Some(document) = StoredParts::decode(bytes) else {
            return true;
        };
        document.fields.keys().any(|id| parts.contains(id))
    }

    fn partial_merge(&self, _key: &[u8], left: &[u8], right: &[u8]) -> Option<Vec<u8>> {
        if matches!(decode(left), Some((HEAD_SET, _))) {
            return head_set::fold(left, right);
        }
        if matches!(decode(left), Some((VECTOR_LINKS, _))) {
            return vector::fold(left, right);
        }
        if matches!(decode(left), Some((OWED, _))) {
            return owed::fold(left, right);
        }
        if matches!(decode(left), Some((DOCID_BITMAP, _))) {
            return docid_bitmap::fold(left, right);
        }
        if let (Some((DOCUMENT, left)), Some((DOCUMENT, right))) = (decode(left), decode(right)) {
            let mut left = StoredDocument::decode(left)?;
            let right = StoredDocument::decode(right)?;
            if !folds_exactly(&self.crdts, &left) || !folds_exactly(&self.crdts, &right) {
                return None;
            }
            left.fold(right, &self.crdts)?;
            return document_parts(&left);
        }
        if let (Some((STATS, left)), Some((STATS, right))) = (decode(left), decode(right)) {
            // Two counts add exactly, so a shard's operand run folds into one
            // value however many writes it summarises. Without this every
            // statistics read re-summed every write since the last flush, so a
            // BM25 query got slower as the collection grew (#4335).
            // The fold is modelled in `proofs/lean/StatsOperandFold.lean`.
            if left.len() != 32 || right.len() != 32 {
                return None;
            }
            let left = (
                i128::from_be_bytes(left[..16].try_into().ok()?),
                i128::from_be_bytes(left[16..].try_into().ok()?),
            );
            let right = (
                i128::from_be_bytes(right[..16].try_into().ok()?),
                i128::from_be_bytes(right[16..].try_into().ok()?),
            );
            // A fold must refuse wherever the unfolded merge would. Adding an
            // increase to a decrease can cancel, and the folded total then
            // never sees the intermediate sum the unfolded one would have
            // overflowed on. Only like-directed operands fold, then, so no
            // partial sum is further from zero than the sum folded.
            // Zero adds nothing, so it cannot cancel anything either.
            let same_direction = |a: i128, b: i128| a == 0 || b == 0 || (a > 0) == (b > 0);
            if !same_direction(left.0, right.0) || !same_direction(left.1, right.1) {
                return None;
            }
            let documents = left.0.checked_add(right.0)?;
            let length = left.1.checked_add(right.1)?;
            return Some(encode(
                STATS,
                &[documents.to_be_bytes(), length.to_be_bytes()].concat(),
            ));
        }
        let (INT64, left) = decode(left)? else {
            return None;
        };
        let (INT64, right) = decode(right)? else {
            return None;
        };
        Some(encode(
            INT64,
            &add_legacy(ValueKind::Int64, left.to_vec(), right)?,
        ))
    }
    // Floats retain their operand order: folding a pair could change
    // rounding.
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
