//! Which BM25 pages a scan can read best match first, and the matches it reads.
//!
//! `order: {_alias: {score: DESC}}` with a `limit` asks for the best matches
//! only. The search has already scored every match from its index, so the scan
//! reads the documents in the order of those scores and the page ends the read
//! once it is full, instead of reading and sorting the collection. Modelled by
//! `proofs/lean/FulltextPage.lean`.

use std::cmp::Ordering;

use schema::CollectionVersion;
use serde_json::{Map, Value as JsonValue};

use crate::mapper::{Filter, FilterOp, FullTextSearch, OrderDirection, Requestable, Select};

/// The search whose score alone orders `select`'s page.
pub(crate) struct RankedSearch<'a> {
    pub(crate) search: &'a FullTextSearch,
    /// The rows the page needs: its limit and the offset before it.
    rows: usize,
    floor: Option<Floor>,
}

/// The lowest score a filter keeps.
#[derive(Clone, Copy)]
enum Floor {
    Above(f64),
    From(f64),
}

impl Floor {
    fn keeps(self, score: f64) -> bool {
        match self {
            Self::Above(floor) => score > floor,
            Self::From(floor) => score >= floor,
        }
    }
}

impl<'a> RankedSearch<'a> {
    /// `None` for a page whose rows or order depend on more than one search's
    /// scores: it is answered by reading and sorting the collection.
    pub(crate) fn of(select: &'a Select, collection: &CollectionVersion) -> Option<Self> {
        let limit = select.limit.as_ref()?;
        let rows = limit.limit.filter(|limit| *limit > 0)?;
        let rows = usize::try_from(rows.checked_add(limit.offset)?).ok()?;
        let [order] = select.order_by.as_ref()?.conditions.as_slice() else {
            return None;
        };
        let [name] = order.fields.as_slice() else {
            return None;
        };
        let reads_the_collection = matches!(order.direction, OrderDirection::Desc)
            && select.doc_ids.is_none()
            && select.cid.is_none()
            && select.group_by.is_none()
            && select.general_join.is_none()
            && !select.show_deleted
            && !select.is_encrypted
            && !select.exhaustive
            && !select.is_cursor
            && collection.query.is_none()
            && collection.chunk_of.is_none();
        if !reads_the_collection || collection.field_by_name(name).is_some() {
            return None;
        }

        let mut ranking = None;
        for field in &select.fields {
            match field {
                Requestable::FullTextSearch(search) if search.output_name() == name => {
                    if ranking.replace(search).is_some() {
                        return None;
                    }
                }
                Requestable::Field(field) if field.output_name() == name => return None,
                Requestable::Select(select) if select.field.output_name() == name => return None,
                Requestable::Aggregate(_) | Requestable::Similarity(_) => return None,
                _ => {}
            }
        }
        let search = ranking.filter(|search| {
            !search.target_fields.is_empty()
                && search
                    .target_fields
                    .iter()
                    .all(|field| !field.contains('.'))
        })?;

        let floor = match &select.filter {
            Some(filter) if !filter.conditions().is_empty() => Some(score_floor(filter, name)?),
            _ => None,
        };
        Some(Self {
            search,
            rows,
            floor,
        })
    }

    /// The matches among `scores` that the page can hold.
    pub(crate) fn matches<S>(&self, scores: S) -> RankedMatches
    where
        S: ExactSizeIterator<Item = (u64, f64)>,
    {
        RankedMatches {
            output_name: self.search.output_name().to_owned(),
            scored: scores.len() as u64,
            matches: scores
                .filter(|(_, score)| {
                    *score > 0.0 && self.floor.is_none_or(|floor| floor.keeps(*score))
                })
                .collect(),
            rows: self.rows,
            // A document no term matches scores exactly 0.
            unmatched_rows: self.floor.is_none_or(|floor| floor.keeps(0.0)),
        }
    }
}

/// The floor `filter` sets on the score `name`, when that is all it does.
fn score_floor(filter: &Filter, name: &str) -> Option<Floor> {
    let (alias, scores) = only(filter.conditions())?;
    let (score, condition) = only(scores.as_object()?)?;
    let (op, floor) = only(condition.as_object()?)?;
    if alias != "_alias" || score != name {
        return None;
    }
    match FilterOp::parse(op)? {
        FilterOp::Gt => floor.as_f64().map(Floor::Above),
        FilterOp::Gte => floor.as_f64().map(Floor::From),
        _ => None,
    }
}

/// The entry of an `object` that holds just one.
fn only(object: &Map<String, JsonValue>) -> Option<(&String, &JsonValue)> {
    object.iter().next().filter(|_| object.len() == 1)
}

/// The matches a page can hold, which a scan reads best first.
#[derive(Clone, Debug)]
pub(crate) struct RankedMatches {
    /// The name the query gives the score.
    pub(crate) output_name: String,
    /// Short ID and score of each match, in no order.
    pub(crate) matches: Vec<(u64, f64)>,
    /// The documents the search scored, for explain.
    pub(crate) scored: u64,
    /// The rows the page needs.
    pub(crate) rows: usize,
    /// Whether documents that match nothing follow the matches.
    pub(crate) unmatched_rows: bool,
}

/// Best score first. Equal scores keep the storage order a collection scan
/// reads them in, so a page is the same whichever way it is answered.
pub(crate) fn best_first(a: &(u64, f64), b: &(u64, f64)) -> Ordering {
    b.1.total_cmp(&a.1).then(a.0.cmp(&b.0))
}
