//! OrderByNode for sorting query results

use async_trait::async_trait;
use serde_json::Value as JsonValue;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{OrderBy, OrderCondition, OrderDirection};
use crate::planner::{index_selection::CursorSeek, Doc, ExecInfo, PlanNode};

/// One row retained by the bounded top-k heap, with the order keys it was
/// admitted on so heap comparisons need not revisit the document.
struct RankedDoc {
    keys: Vec<(Option<JsonValue>, OrderDirection)>,
    sequence: u64,
    doc: Doc,
}

impl RankedDoc {
    /// Query order: `Less` is a better rank, so a max-heap's top is the worst
    /// retained row. Equal order keys keep source order.
    fn cmp_ranked(&self, other: &Self) -> Ordering {
        for ((a, direction), (b, _)) in self.keys.iter().zip(&other.keys) {
            let cmp = match direction {
                OrderDirection::Asc => OrderByNode::compare_values(a.as_ref(), b.as_ref()),
                OrderDirection::Desc => {
                    OrderByNode::compare_values(a.as_ref(), b.as_ref()).reverse()
                }
            };
            if cmp != Ordering::Equal {
                return cmp;
            }
        }
        self.sequence.cmp(&other.sequence)
    }
}

impl PartialEq for RankedDoc {
    fn eq(&self, other: &Self) -> bool {
        self.cmp_ranked(other) == Ordering::Equal
    }
}

impl Eq for RankedDoc {}

impl PartialOrd for RankedDoc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RankedDoc {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_ranked(other)
    }
}

/// OrderByNode sorts documents based on ORDER BY conditions.
///
/// A known ordered prefix bounds buffering to one equal-prefix group.
/// Without that guarantee the full source must be sorted before yielding.
///
/// Follows Go DefraDB semantics:
/// - Null values sort before non-null values (nulls first)
/// - Multi-field ordering with proper precedence
/// - Stable sort preserves original order for equal elements
pub struct OrderByNode {
    source: Box<dyn PlanNode>,
    order_by: OrderBy,
    document_mapping: DocumentMapping,
    buffer: Vec<Doc>,
    position: usize,
    ordered_prefix: usize,
    fetch_limit: Option<usize>,
    pending: Option<Doc>,
    exhausted: bool,
    current_doc: Doc,
    /// Execution statistics for explain execute mode
    exec_info: ExecInfo,
    /// Cooperative yield budget while emitting buffered sorted rows.
    emit_budget: workers::Budget,
}

impl OrderByNode {
    /// Create a new OrderByNode wrapping a source
    pub fn new(
        source: Box<dyn PlanNode>,
        order_by: OrderBy,
        document_mapping: DocumentMapping,
    ) -> Self {
        Self {
            source,
            order_by,
            document_mapping,
            buffer: Vec::new(),
            position: 0,
            ordered_prefix: 0,
            fetch_limit: None,
            pending: None,
            exhausted: false,
            current_doc: Doc::default(),
            exec_info: ExecInfo::default(),
            emit_budget: workers::Budget::new(64),
        }
    }

    pub(crate) fn with_ordered_prefix(mut self, count: usize) -> Self {
        self.ordered_prefix = count.min(self.order_by.conditions.len());
        self
    }

    fn sort_buffer(&mut self) {
        // Pre-resolve the leading field index for each order condition so the
        // comparator avoids repeating hash lookups on every comparison.
        let resolved: Vec<(Option<usize>, &[String], OrderDirection)> = self
            .order_by
            .conditions
            .iter()
            .map(|condition| {
                let index = condition.fields.first().and_then(|field_name| {
                    self.document_mapping
                        .try_find_index_from_render_key(field_name)
                        .or_else(|| self.document_mapping.first_index_of_name(field_name))
                });
                let nested = if condition.fields.len() > 1 {
                    &condition.fields[1..]
                } else {
                    &[]
                };
                (index, nested, condition.direction)
            })
            .collect();

        // Sort the buffer using stable sort (preserves order of equal elements)
        self.buffer
            .sort_by(|a, b| Self::compare_docs_static(a, b, &resolved));
    }

    /// Compare two documents along pre-resolved order conditions.
    fn compare_docs_static(
        a: &Doc,
        b: &Doc,
        resolved: &[(Option<usize>, &[String], OrderDirection)],
    ) -> Ordering {
        for &(index, nested, direction) in resolved {
            let a_val = index
                .and_then(|idx| a.get(idx))
                .and_then(|val| Self::traverse_nested_value(val, nested));
            let b_val = index
                .and_then(|idx| b.get(idx))
                .and_then(|val| Self::traverse_nested_value(val, nested));
            let cmp = Self::compare_values(a_val, b_val);
            let cmp = match direction {
                OrderDirection::Asc => cmp,
                OrderDirection::Desc => cmp.reverse(),
            };
            if cmp != Ordering::Equal {
                return cmp;
            }
        }
        Ordering::Equal
    }

    /// Keep only the first `limit + offset` rows while the source streams.
    pub(crate) fn with_fetch_limit(mut self, limit: Option<u64>, offset: u64) -> Self {
        self.fetch_limit =
            limit.and_then(|limit| usize::try_from(limit.saturating_add(offset)).ok());
        self
    }

    async fn load_order_group(&mut self) -> Result<()> {
        self.buffer.clear();
        self.position = 0;
        if let Some(doc) = self.pending.take() {
            self.buffer.push(doc);
        }
        while !self.exhausted {
            if !self.source.next().await? {
                self.exhausted = true;
                break;
            }
            let doc = self.source.take_value();
            if let Some(first) = self.buffer.first() {
                let same_prefix =
                    self.order_by.conditions[..self.ordered_prefix]
                        .iter()
                        .all(|condition| {
                            Self::compare_by_condition_static(
                                first,
                                &doc,
                                condition,
                                &self.document_mapping,
                            ) == Ordering::Equal
                        });
                if !same_prefix {
                    self.pending = Some(doc);
                    break;
                }
            }
            self.buffer.push(doc);
        }
        if self.buffer.len() >= 64 {
            workers::yield_now().await;
        }
        self.sort_buffer();
        Ok(())
    }

    /// Compare two JSON values, returning Ordering.
    ///
    /// Follows Go DefraDB semantics:
    /// - Null < any non-null value
    /// - Same-type comparisons use natural ordering
    /// - Cross-type comparisons fall back to type name ordering
    fn compare_values(a: Option<&JsonValue>, b: Option<&JsonValue>) -> Ordering {
        match (a, b) {
            // Both null or missing - equal
            (None, None) => Ordering::Equal,
            (Some(JsonValue::Null), Some(JsonValue::Null)) => Ordering::Equal,
            (None, Some(JsonValue::Null)) => Ordering::Equal,
            (Some(JsonValue::Null), None) => Ordering::Equal,

            // Null/missing before any value
            (None, Some(_)) => Ordering::Less,
            (Some(JsonValue::Null), Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(_), Some(JsonValue::Null)) => Ordering::Greater,

            // Both have values
            (Some(a_val), Some(b_val)) => Self::compare_non_null(a_val, b_val),
        }
    }

    /// Compare two non-null JSON values
    fn compare_non_null(a: &JsonValue, b: &JsonValue) -> Ordering {
        match (a, b) {
            // Numbers: exact where the two differ, so integers above 2^53
            // order as written rather than tying. NaN falls back to equal.
            (JsonValue::Number(a_num), JsonValue::Number(b_num)) => {
                let order = crate::plan::aggregate::compare_numbers(a_num, b_num);
                match (a_num.as_f64(), b_num.as_f64()) {
                    (Some(a), Some(b)) if a.is_nan() || b.is_nan() => Ordering::Equal,
                    _ => order,
                }
            }

            // Strings
            (JsonValue::String(a_str), JsonValue::String(b_str)) => a_str.cmp(b_str),

            // Booleans: false < true
            (JsonValue::Bool(a_bool), JsonValue::Bool(b_bool)) => a_bool.cmp(b_bool),

            // Arrays: compare element by element
            (JsonValue::Array(a_arr), JsonValue::Array(b_arr)) => {
                for (a_elem, b_elem) in a_arr.iter().zip(b_arr.iter()) {
                    let cmp = Self::compare_non_null(a_elem, b_elem);
                    if cmp != Ordering::Equal {
                        return cmp;
                    }
                }
                a_arr.len().cmp(&b_arr.len())
            }

            // Objects: compare by JSON string representation (last resort)
            (JsonValue::Object(_), JsonValue::Object(_)) => {
                let a_str = a.to_string();
                let b_str = b.to_string();
                a_str.cmp(&b_str)
            }

            // Different types: compare by type name for deterministic ordering
            _ => Self::type_order(a).cmp(&Self::type_order(b)),
        }
    }

    /// Get type ordering priority (for cross-type comparisons)
    fn type_order(v: &JsonValue) -> u8 {
        match v {
            JsonValue::Null => 0,
            JsonValue::Bool(_) => 1,
            JsonValue::Number(_) => 2,
            JsonValue::String(_) => 3,
            JsonValue::Array(_) => 4,
            JsonValue::Object(_) => 5,
        }
    }

    /// Static version of compare_by_condition
    fn compare_by_condition_static(
        a: &Doc,
        b: &Doc,
        condition: &OrderCondition,
        mapping: &DocumentMapping,
    ) -> Ordering {
        let a_val = Self::get_field_value_static(a, &condition.fields, mapping);
        let b_val = Self::get_field_value_static(b, &condition.fields, mapping);

        let cmp = Self::compare_values(a_val, b_val);

        match condition.direction {
            OrderDirection::Asc => cmp,
            OrderDirection::Desc => cmp.reverse(),
        }
    }

    /// Static version of get_field_value.
    ///
    /// Handles both simple field paths (["age"]) and nested relation paths (["author", "age"]).
    /// For nested paths, traverses the JSON object hierarchy to find the target value.
    /// Also supports ordering by aliased fields (via render_keys).
    fn get_field_value_static<'a>(
        doc: &'a Doc,
        fields: &[String],
        mapping: &DocumentMapping,
    ) -> Option<&'a JsonValue> {
        if fields.is_empty() {
            return None;
        }

        let field_name = &fields[0];
        // For ORDER BY with aliases (_alias directive), we need to look up by render_key first
        // because the alias name maps to the actual field index via render_keys.
        // Only fall back to indexes_by_name for regular field names.
        let by_render_key = mapping.try_find_index_from_render_key(field_name);
        let by_name = mapping.first_index_of_name(field_name);
        let index = by_render_key.or(by_name)?;
        let value = doc.get(index)?;

        // If there are more path segments, traverse the nested object
        if fields.len() > 1 {
            Self::traverse_nested_value(value, &fields[1..])
        } else {
            Some(value)
        }
    }

    /// Traverse a nested JSON value to find a field at the given path.
    fn traverse_nested_value<'a>(value: &'a JsonValue, path: &[String]) -> Option<&'a JsonValue> {
        if path.is_empty() {
            return Some(value);
        }

        match value {
            JsonValue::Object(obj) => {
                let field_value = obj.get(&path[0])?;
                if path.len() > 1 {
                    Self::traverse_nested_value(field_value, &path[1..])
                } else {
                    Some(field_value)
                }
            }
            JsonValue::Null => None,
            _ => None, // Can't traverse into non-object values
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for OrderByNode {
    async fn init(&mut self) -> Result<()> {
        self.buffer.clear();
        self.position = 0;
        self.pending = None;
        self.exhausted = false;
        self.exec_info = ExecInfo::default();
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        // Validate that the first field of all ORDER BY paths exists in the document mapping.
        // For nested paths like ["author", "age"], we only validate "author" exists here;
        // the nested field traversal handles further validation during comparison.
        // Also supports aliased fields via render_keys.
        for condition in &self.order_by.conditions {
            if !condition.fields.is_empty() {
                let first_field = &condition.fields[0];
                let exists = self
                    .document_mapping
                    .first_index_of_name(first_field)
                    .is_some()
                    || self
                        .document_mapping
                        .try_find_index_from_render_key(first_field)
                        .is_some();
                if !exists {
                    return Err(QueryError::execution(format!(
                        "field or alias not found. Name: {}",
                        first_field
                    )));
                }
            }
        }

        self.source.start().await?;
        if self.ordered_prefix > 0 {
            return Ok(());
        }

        if let Some(fetch_limit) = self.fetch_limit {
            let order_by = &self.order_by;
            let mapping = &self.document_mapping;
            let mut ranked: BinaryHeap<RankedDoc> =
                BinaryHeap::with_capacity(fetch_limit.min(1024));
            let mut sequence = 0u64;
            while self.source.next().await? {
                if fetch_limit == 0 {
                    sequence = sequence.saturating_add(1);
                    continue;
                }
                let admit = ranked.len() < fetch_limit
                    || match ranked.peek() {
                        Some(worst) => {
                            Self::compare_docs_static(
                                &worst.doc,
                                self.source.value(),
                                order_by,
                                mapping,
                            )
                            .then_with(|| worst.sequence.cmp(&sequence))
                                == Ordering::Greater
                        }
                        None => true,
                    };
                if admit {
                    let keys = order_by
                        .conditions
                        .iter()
                        .map(|condition| {
                            (
                                Self::get_field_value_static(
                                    self.source.value(),
                                    &condition.fields,
                                    mapping,
                                )
                                .cloned(),
                                condition.direction,
                            )
                        })
                        .collect();
                    let candidate = RankedDoc {
                        keys,
                        sequence,
                        doc: self.source.value().deep_clone(),
                    };
                    if ranked.len() == fetch_limit {
                        ranked.pop();
                    }
                    ranked.push(candidate);
                }
                sequence = sequence.saturating_add(1);
            }
            let mut ranked = ranked.into_vec();
            ranked.sort();
            self.buffer = ranked.into_iter().map(|ranked| ranked.doc).collect();
            return Ok(());
        }

        // Buffer all documents from source
        while self.source.next().await? {
            self.buffer.push(self.source.take_value());
        }
        if self.buffer.len() >= 64 {
            workers::yield_now().await;
        }

        self.sort_buffer();

        Ok(())
    }

    async fn next(&mut self) -> Result<bool> {
        self.exec_info.iterations += 1;

        if self.position >= self.buffer.len() && self.ordered_prefix > 0 {
            self.load_order_group().await?;
        }
        if self.position >= self.buffer.len() {
            return Ok(false);
        }

        self.emit_budget.spend(1).await;
        self.current_doc = std::mem::take(&mut self.buffer[self.position]);
        self.position += 1;
        Ok(true)
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    fn take_value(&mut self) -> Doc {
        std::mem::take(&mut self.current_doc)
    }

    async fn close(&mut self) -> Result<()> {
        self.buffer.clear();
        self.pending = None;
        self.source.close().await
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.source.as_ref())
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.document_mapping
    }

    fn kind(&self) -> &'static str {
        "orderNode"
    }

    fn explain_inner(&self) -> JsonValue {
        let mut obj = serde_json::Map::new();

        // Go DefraDB format: "orderings" array with { "fields": [...], "direction": "ASC/DESC" }
        let orderings: Vec<JsonValue> = self
            .order_by
            .conditions
            .iter()
            .map(|c| {
                let dir = match c.direction {
                    OrderDirection::Asc => "ASC",
                    OrderDirection::Desc => "DESC",
                };
                serde_json::json!({
                    "fields": c.fields,
                    "direction": dir
                })
            })
            .collect();
        obj.insert("orderings".to_string(), JsonValue::Array(orderings));

        // Recursively explain child node - merge their wrapped structure
        let child_explain = self.source.explain();
        if let Some(child_obj) = child_explain.as_object() {
            for (key, value) in child_obj {
                obj.insert(key.clone(), value.clone());
            }
        }

        JsonValue::Object(obj)
    }

    fn set_cursor_seek(&mut self, seek: CursorSeek) -> bool {
        self.source.set_cursor_seek(seek)
    }

    fn set_cursor_fetch_limit(&mut self, _limit: u64) -> bool {
        // OrderBy buffers and re-sorts all input rows; bounding the scan below
        // it would drop rows the sort needs. Do not forward.
        false
    }

    fn page_info(&self) -> Option<crate::plan::CursorPageInfo> {
        self.source.page_info()
    }

    fn exec_info(&self) -> ExecInfo {
        self.exec_info.clone()
    }

    fn explain_execute_inner(&self) -> JsonValue {
        let mut obj = serde_json::Map::new();

        obj.insert(
            "iterations".to_string(),
            serde_json::json!(self.exec_info.iterations),
        );

        let child_explain = self.source.explain_execute();
        if let Some(child_obj) = child_explain.as_object() {
            for (key, value) in child_obj {
                obj.insert(key.clone(), value.clone());
            }
        }

        JsonValue::Object(obj)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::OrderByNode;
    use crate::document::DocumentMapping;
    use crate::error::Result;
    use crate::mapper::{OrderBy, OrderCondition, OrderDirection};
    use crate::planner::{Doc, PlanNode};

    const TWO_POW_53: i64 = 9_007_199_254_740_992;

    /// Upcasting both numbers to `f64` makes every pair above 2^53 tie, so a
    /// sort could not order them; the exact comparator is used instead.
    #[test]
    fn integers_above_two_pow_53_sort_exactly() {
        let low = json!(TWO_POW_53);
        let high = json!(TWO_POW_53 + 1);
        assert_eq!(
            OrderByNode::compare_values(Some(&low), Some(&high)),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            OrderByNode::compare_values(Some(&high), Some(&low)),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            OrderByNode::compare_values(Some(&high), Some(&json!(TWO_POW_53 as f64))),
            std::cmp::Ordering::Greater
        );
    }

    fn mapping() -> DocumentMapping {
        let mut mapping = DocumentMapping::new();
        mapping.add(0, "_docID");
        mapping.add(1, "name");
        mapping.add(2, "score");
        mapping
    }

    struct Rows {
        rows: Vec<Doc>,
        position: usize,
        current: Doc,
        mapping: DocumentMapping,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl PlanNode for Rows {
        async fn init(&mut self) -> Result<()> {
            self.position = 0;
            Ok(())
        }

        async fn start(&mut self) -> Result<()> {
            Ok(())
        }

        async fn next(&mut self) -> Result<bool> {
            let Some(row) = self.rows.get(self.position) else {
                return Ok(false);
            };
            self.position += 1;
            self.current = row.deep_clone();
            Ok(true)
        }

        fn value(&self) -> &Doc {
            &self.current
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
            "scanNode"
        }
    }

    fn row(id: &str, score: Option<i64>) -> Doc {
        let mut doc = Doc::new(3);
        doc.set_doc_id(id);
        doc.set(1, json!(format!("name-{id}")));
        doc.set(2, score.map_or(json!(null), |score| json!(score)));
        doc
    }

    fn order(conditions: &[(&str, OrderDirection)]) -> OrderBy {
        conditions
            .iter()
            .fold(OrderBy::new(), |order, (field, direction)| {
                order.with_condition(OrderCondition::new(*field, *direction))
            })
    }

    async fn top_k(rows: Vec<Doc>, order_by: OrderBy, fetch_limit: usize) -> Vec<(String, i64)> {
        let mapping = mapping();
        let source = Rows {
            rows,
            position: 0,
            current: Doc::default(),
            mapping: mapping.clone(),
        };
        let mut node = OrderByNode::new(Box::new(source), order_by, mapping)
            .with_fetch_limit(Some(fetch_limit as u64), 0);
        node.init().await.unwrap();
        node.start().await.unwrap();
        let mut results = Vec::new();
        while node.next().await.unwrap() {
            let doc = node.value();
            results.push((
                doc.doc_id().unwrap().to_string(),
                doc.get(2).and_then(|value| value.as_i64()).unwrap(),
            ));
        }
        results
    }

    #[test]
    fn bounded_top_k_matches_a_full_sort_for_each_direction() {
        workers::block_on(async {
            let rows: Vec<Doc> = (0..100)
                .map(|index| row(&format!("doc-{index:03}"), Some(index)))
                .collect();
            for (direction, expected) in [
                (OrderDirection::Desc, (50..100).rev().collect::<Vec<_>>()),
                (OrderDirection::Asc, (0..50).collect::<Vec<_>>()),
            ] {
                let got = top_k(rows.clone(), order(&[("score", direction)]), 50).await;
                let got: Vec<i64> = got.into_iter().map(|(_, score)| score).collect();
                assert_eq!(got, expected, "{direction:?}");
            }
        })
        .unwrap();
    }

    #[test]
    fn bounded_top_k_keeps_source_order_for_equal_keys() {
        workers::block_on(async {
            let rows = vec![
                row("a", Some(5)),
                row("b", Some(3)),
                row("c", Some(5)),
                row("d", Some(1)),
                row("e", Some(3)),
                row("f", Some(5)),
            ];
            let got = top_k(rows.clone(), order(&[("score", OrderDirection::Asc)]), 4).await;
            let ids: Vec<&str> = got.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(ids, ["d", "b", "e", "a"]);

            let got = top_k(rows, order(&[("score", OrderDirection::Desc)]), 4).await;
            let ids: Vec<&str> = got.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(ids, ["a", "c", "f", "b"]);
        })
        .unwrap();
    }

    #[test]
    fn bounded_top_k_orders_by_each_condition_in_turn() {
        workers::block_on(async {
            let mut rows = vec![
                row("a", Some(1)),
                row("b", Some(2)),
                row("c", Some(1)),
                row("d", Some(2)),
            ];
            rows[0].set(1, json!("z"));
            rows[2].set(1, json!("a"));
            rows[1].set(1, json!("y"));
            rows[3].set(1, json!("b"));
            let got = top_k(
                rows,
                order(&[
                    ("score", OrderDirection::Desc),
                    ("name", OrderDirection::Asc),
                ]),
                4,
            )
            .await;
            let ids: Vec<&str> = got.iter().map(|(id, _)| id.as_str()).collect();
            // score DESC: d(name b), b(name y), then score 1: c(name a), a(name z).
            assert_eq!(ids, ["d", "b", "c", "a"]);
        })
        .unwrap();
    }
}
