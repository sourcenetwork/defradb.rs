use std::collections::{BTreeSet, VecDeque};

use async_trait::async_trait;
use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value;
use workers::Budget;

use crate::document::DocumentMapping;
use crate::error::Result;
use crate::planner::{Doc, ExecInfo, PlanNode};

const ROWS_PER_SLICE: u32 = 128;

pub(crate) struct GroupedSimilarityNode {
    source: Box<dyn PlanNode>,
    members: DocumentMapping,
    output: DocumentMapping,
    parent_index: usize,
    score_index: usize,
    list_index: usize,
    limits: PageLimits,
    zero_score: ZeroScore,
    rows: VecDeque<Doc>,
    current: Doc,
    exec_info: ExecInfo,
}

/// How many articles a page keeps and how many passages each keeps.
#[derive(Clone, Copy)]
pub(crate) struct PageLimits {
    pub(crate) groups: usize,
    pub(crate) members: usize,
}

/// What a score of zero means to the ranking.
#[derive(Clone, Copy)]
pub(crate) enum ZeroScore {
    /// Zero is a score like any other, as a vector similarity's is.
    Ranked,
    /// Zero means the passage was not scored, as `BM25` reports for a passage
    /// holding none of the query's terms.
    NotScored,
}

type BookRank = (DescendingScore, String);

struct ScoredPassage {
    score: DescendingScore,
    row: Doc,
}

#[derive(Clone, Copy)]
struct DescendingScore(f64);

impl PartialEq for DescendingScore {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for DescendingScore {}

impl PartialOrd for DescendingScore {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DescendingScore {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.0.total_cmp(&self.0)
    }
}

impl GroupedSimilarityNode {
    pub(crate) fn new(
        source: Box<dyn PlanNode>,
        output: DocumentMapping,
        parent_index: usize,
        score_index: usize,
        list_index: usize,
        limits: PageLimits,
        zero_score: ZeroScore,
    ) -> Self {
        let members = source.document_map().clone();
        Self {
            source,
            members,
            output,
            parent_index,
            score_index,
            list_index,
            limits,
            zero_score,
            rows: VecDeque::new(),
            current: Doc::default(),
            exec_info: ExecInfo::default(),
        }
    }

    async fn leaders(&mut self) -> Result<BTreeSet<BookRank>> {
        let mut ranks = BTreeSet::new();
        let mut by_book = RapidHashMap::new();
        let mut budget = Budget::new(ROWS_PER_SLICE);
        while self.source.next().await? {
            budget.spend(1).await;
            let Some((book, score)) = self.rank(self.source.value()) else {
                continue;
            };
            if let Some(previous) = by_book.get(book) {
                if *previous <= score {
                    continue;
                }
                ranks.remove(&(*previous, book.to_owned()));
            } else if ranks.len() == self.limits.groups
                && ranks.last().is_some_and(|(last_score, last_book)| {
                    (score, book) >= (*last_score, last_book.as_str())
                })
            {
                continue;
            }
            by_book.insert(book.to_owned(), score);
            ranks.insert((score, book.to_owned()));
            if ranks.len() > self.limits.groups {
                if let Some((_, evicted)) = ranks.pop_last() {
                    by_book.remove(&evicted);
                }
            }
        }
        Ok(ranks)
    }

    fn rank<'row>(&self, row: &'row Doc) -> Option<(&'row str, DescendingScore)> {
        let parent = row.get(self.parent_index)?.as_str()?;
        let score = row.get(self.score_index)?.as_f64()?;
        // A passage the query did not score cannot lead or fill an article's page.
        if matches!(self.zero_score, ZeroScore::NotScored) && score <= 0.0 {
            return None;
        }
        // Both signs of zero tie in a similarity score.
        Some((parent, DescendingScore(score + 0.0)))
    }

    async fn collect(&mut self, leaders: BTreeSet<BookRank>) -> Result<()> {
        let mut books: RapidHashMap<String, Vec<ScoredPassage>> = leaders
            .iter()
            .map(|(_, book)| (book.clone(), Vec::new()))
            .collect();
        let mut budget = Budget::new(ROWS_PER_SLICE);
        while self.source.next().await? {
            budget.spend(1).await;
            let row = self.source.value();
            let Some((book, score)) = self.rank(row) else {
                continue;
            };
            if let Some(passages) = books.get_mut(book) {
                insert_passage(passages, row, score, self.limits.members);
            }
        }
        for (_, book) in leaders {
            let Some(passages) = books.remove(&book) else {
                continue;
            };
            if passages.is_empty() {
                continue;
            }
            let mut rendered = Vec::with_capacity(passages.len());
            for passage in passages {
                rendered.push(self.members.render_doc_to_json(&passage.row));
                budget.spend(1).await;
            }
            let mut row = Doc::new(self.output.field_count());
            row.set(self.parent_index, Value::String(book));
            row.set(self.list_index, Value::Array(rendered));
            self.rows.push_back(row);
        }
        Ok(())
    }
}

fn insert_passage(
    passages: &mut Vec<ScoredPassage>,
    row: &Doc,
    score: DescendingScore,
    limit: usize,
) {
    let position =
        passages.partition_point(|kept| (kept.score, kept.row.doc_id()) <= (score, row.doc_id()));
    if position < limit {
        if passages.len() == limit {
            passages.pop();
        }
        passages.insert(
            position,
            ScoredPassage {
                score,
                row: row.deep_clone(),
            },
        );
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for GroupedSimilarityNode {
    async fn init(&mut self) -> Result<()> {
        self.rows.clear();
        self.exec_info = ExecInfo::default();
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await?;
        let leaders = self.leaders().await?;
        self.exec_info.merge(&self.source.exec_info());
        if !leaders.is_empty() {
            // A book may enter the page late, after some of its passages went by.
            self.source.close().await?;
            self.source.init().await?;
            self.source.start().await?;
            self.collect(leaders).await?;
            self.exec_info.merge(&self.source.exec_info());
        }
        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        let Some(row) = self.rows.pop_front() else {
            return Ok(false);
        };
        self.current = row;
        Ok(true)
    }

    fn value(&self) -> &Doc {
        &self.current
    }

    async fn close(&mut self) -> Result<()> {
        self.source.close().await
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.source.as_ref())
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.output
    }

    fn exec_info(&self) -> ExecInfo {
        self.exec_info.clone()
    }

    fn kind(&self) -> &'static str {
        "groupedSimilarityNode"
    }
}
