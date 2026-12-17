mod bind;

use std::sync::Arc;

use futures::stream;
use identity::auth::Caller;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value;
use tracing::debug;

use crate::bridge::join::{join_selection, JoinSelection};
use crate::bridge::{AggFunc, JoinType};
use crate::encode;

use self::bind::{BoundJoin, BoundJoinAggregate, GroupSlot, JoinPlan};
use super::{pg_error, DefraQueryHandler};

impl DefraQueryHandler {
    pub(super) async fn describe_join(
        &self,
        select: &sqlparser::ast::Select,
    ) -> PgWireResult<Vec<FieldInfo>> {
        let selection =
            join_selection(select).map_err(|error| pg_error("42601", error.to_string()))?;
        let sources = self.join_sources(&selection).await?;
        Ok(JoinPlan::bind(&sources, &selection)?.fields)
    }

    async fn join_sources<'query>(
        &self,
        selection: &'query JoinSelection,
    ) -> PgWireResult<Vec<JoinSource<'query>>> {
        let mut sources = Vec::with_capacity(selection.joins.len() + 1);
        for (table, alias) in std::iter::once((
            selection.primary_table.as_str(),
            selection.primary_alias.as_str(),
        ))
        .chain(
            selection
                .joins
                .iter()
                .map(|join| (join.table_name.as_str(), join.alias.as_str())),
        ) {
            let collection = self
                .collections
                .get_collection(table)
                .await
                .map_err(|e| PgWireError::ApiError(Box::new(e)))?
                .ok_or_else(|| pg_error("42P01", format!("relation \"{table}\" does not exist")))?;
            sources.push(JoinSource { alias, collection });
        }
        Ok(sources)
    }

    async fn join_documents(
        &self,
        table: &str,
        graphql: &str,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Value>> {
        debug!(graphql, "JOIN: querying table");
        #[cfg(test)]
        self.join_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut response = self.execute_graphql(graphql, txn_id, caller).await?;
        if response.has_errors() {
            return Err(pg_error("XX000", super::format_errors(&response.errors)));
        }
        Ok(response
            .data
            .as_mut()
            .and_then(|data| data.get_mut(table))
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_join(
        &self,
        selection: &JoinSelection,
        filter: Option<&str>,
        _order: Option<&str>,
        limit: Option<&str>,
        offset: Option<&str>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let sources = self.join_sources(selection).await?;
        let JoinPlan {
            joins,
            columns,
            aggregates,
            fields,
            group_slots,
        } = JoinPlan::bind(&sources, selection)?;
        let offset_n = offset.and_then(|o| o.parse().ok()).unwrap_or(0);
        let take = limit.and_then(|l| l.parse().ok()).unwrap_or(usize::MAX);
        if take == 0 {
            #[cfg(test)]
            self.join_visits
                .store(0, std::sync::atomic::Ordering::Relaxed);
            return Ok(Response::Query(QueryResponse::new(
                Arc::new(fields),
                stream::empty(),
            )));
        }

        let mut documents = Vec::with_capacity(sources.len());
        let primary_table = &selection.primary_table;
        let args = filter
            .map(|f| format!("(filter: {{{f}}})"))
            .unwrap_or_default();
        let requested = build_field_list(0, &columns, &aggregates, &joins);
        let graphql = format!("query {{ {primary_table}{args} {{ {requested} }} }}");
        documents.push(
            self.join_documents(primary_table, &graphql, txn_id, caller)
                .await?,
        );

        for (index, join) in joins.iter().enumerate() {
            // Match the right-hand filter's scalar type before the walker
            // compares keys. Numeric spelling is safe inside a string literal.
            let mut list = Vec::new();
            for key in documents[join.left_source]
                .iter()
                .filter_map(|doc| doc.get(join.left_col))
                .filter(|v| v.is_string() || v.is_number() || v.is_boolean())
            {
                list.push(if list.is_empty() { b'[' } else { b',' });
                let quote = join.right_is_text && key.is_number();
                if quote {
                    list.push(b'"');
                }
                serde_json::to_writer(&mut list, key).expect("scalar join keys serialize");
                if quote {
                    list.push(b'"');
                }
            }
            if list.is_empty() {
                if join.clause.join_type == JoinType::Inner {
                    documents[0].clear();
                    break;
                }
                documents.push(Vec::new());
                continue;
            }

            list.push(b']');
            let list = String::from_utf8(list).expect("JSON scalars are UTF-8");
            let requested = build_field_list(index + 1, &columns, &aggregates, &joins);
            let table = &join.clause.table_name;
            let graphql = format!(
                "query {{ {table}(filter: {{{}: {{_in: {list}}}}}) {{ {requested} }} }}",
                join.right_col
            );
            documents.push(self.join_documents(table, &graphql, txn_id, caller).await?);
        }
        documents.resize_with(sources.len(), Vec::new);
        let mut walker = JoinWalker::from_joins(&sources, &joins, &documents);

        let response = if group_slots.is_empty() {
            let rows = walker.window(offset_n, take, &columns);
            encode_join_rows(&rows, fields)
        } else {
            encode_grouped_join_rows(
                &mut walker,
                &columns,
                &aggregates,
                &group_slots,
                fields,
                offset_n,
                take,
            )
        };
        #[cfg(test)]
        self.join_visits
            .store(walker.visited, std::sync::atomic::Ordering::Relaxed);
        response
    }
}

/// A clause's fetched rows, and the join key its table is matched on.
struct JoinRows<'a> {
    table: &'a str,
    join_type: JoinType,
    right_col: &'a str,
    left_col: &'a str,
    /// The table the left key is read from: the primary's, or an earlier
    /// clause's. A context's map is keyed by table name, so the most recent
    /// decided clause of that name wins, as it did before.
    left_table: &'a str,
    docs: &'a [serde_json::Value],
}

/// One clause's decision on the current path: the row it matched, or `None`
/// for the null row a `LEFT` join emits, and the next row to try.
struct Frame {
    chosen: Option<usize>,
    next: usize,
}

/// A depth-first walk over the nested loops the join describes. It holds one
/// row per table and visits each complete path once, in the same order the
/// old product enumeration produced, so a `LIMIT` can stop the walk instead of
/// one row context ever existing per match.
struct JoinWalker<'a> {
    primary_table: &'a str,
    primary: &'a [serde_json::Value],
    clauses: Vec<JoinRows<'a>>,
    frames: Vec<Frame>,
    /// The primary row the current path starts from.
    primary_pos: usize,
    /// Completed paths reached, including those skipped by OFFSET.
    #[cfg(test)]
    visited: usize,
    /// How many clauses have a decision on the current path.
    depth: usize,
    started: bool,
}

impl<'a> JoinWalker<'a> {
    fn from_joins(
        sources: &[JoinSource<'a>],
        joins: &[BoundJoin<'a>],
        documents: &'a [Vec<serde_json::Value>],
    ) -> Self {
        let clauses = joins
            .iter()
            .zip(&documents[1..])
            .map(|(join, docs)| JoinRows {
                table: &join.clause.alias,
                join_type: join.clause.join_type.clone(),
                right_col: join.right_col,
                left_col: join.left_col,
                left_table: sources[join.left_source].alias,
                docs,
            })
            .collect();
        Self::new(sources[0].alias, &documents[0], clauses)
    }

    fn new(
        primary_table: &'a str,
        primary: &'a [serde_json::Value],
        clauses: Vec<JoinRows<'a>>,
    ) -> Self {
        Self {
            primary_table,
            primary,
            frames: clauses
                .iter()
                .map(|_| Frame {
                    chosen: None,
                    next: 0,
                })
                .collect(),
            clauses,
            primary_pos: 0,
            #[cfg(test)]
            visited: 0,
            depth: 0,
            started: false,
        }
    }

    /// Move to the next complete path; false when the walk is over.
    fn advance(&mut self) -> bool {
        if !self.started {
            self.started = true;
        } else {
            self.backtrack();
        }
        loop {
            if self.primary_pos >= self.primary.len() {
                return false;
            }
            if self.depth == self.clauses.len() {
                #[cfg(test)]
                {
                    self.visited += 1;
                }
                return true;
            }
            let level = self.depth;
            if self.descend(level) {
                self.depth += 1;
            } else {
                self.backtrack();
            }
        }
    }

    /// Decide `level` for the current path. False when it has no row left to
    /// try, so the walk must back out of a shallower decision.
    fn descend(&mut self, level: usize) -> bool {
        let clause = &self.clauses[level];
        let start = self.frames[level].next;
        let found = {
            let left = self.left_value(level);
            (start..clause.docs.len())
                .find(|&row| values_match(left, clause.docs[row].get(clause.right_col)))
        };
        if let Some(row) = found {
            self.frames[level].chosen = Some(row);
            return true;
        }
        // No match at all: a LEFT join continues once with the table's
        // columns null. On a re-descent the cursor is past the first row, so
        // this happens only on the first visit to the table.
        if start == 0 && matches!(clause.join_type, JoinType::Left) {
            self.frames[level].chosen = None;
            return true;
        }
        false
    }

    /// Undo the deepest decision and point its frame past it, cascading to a
    /// shallower one when that table has no further row; with none left, the
    /// walk moves to the next primary row.
    fn backtrack(&mut self) {
        while self.depth > 0 {
            let level = self.depth - 1;
            self.depth = level;
            let further = match self.frames[level].chosen {
                Some(row) => {
                    self.frames[level].next = row + 1;
                    self.frames[level].chosen = None;
                    row + 1 < self.clauses[level].docs.len()
                }
                // The null row is a table's only option.
                None => false,
            };
            for deeper in &mut self.frames[level + 1..] {
                deeper.chosen = None;
                deeper.next = 0;
            }
            if further {
                return;
            }
        }
        self.primary_pos += 1;
        for frame in &mut self.frames {
            frame.chosen = None;
            frame.next = 0;
        }
    }

    /// The left key of `level`'s clause on the current path.
    fn left_value(&self, level: usize) -> Option<&serde_json::Value> {
        let clause = &self.clauses[level];
        self.current_doc(clause.left_table)
            .and_then(|doc| doc.get(clause.left_col))
    }

    /// The row the current path holds for `table`, if any. Later clauses
    /// overwrite earlier ones of the same name, as the old per-context map
    /// did.
    fn current_doc(&self, table: &str) -> Option<&serde_json::Value> {
        for level in (0..self.depth.min(self.clauses.len())).rev() {
            let clause = &self.clauses[level];
            if clause.table == table {
                if let Some(row) = self.frames[level].chosen {
                    return clause.docs.get(row);
                }
            }
        }
        (self.primary_table == table).then(|| &self.primary[self.primary_pos])
    }

    /// The complete paths a window returns: skip whole paths, then at most
    /// `take` projected rows. `take == 0` advances nothing.
    fn window(&mut self, skip: usize, take: usize, projection: &[JoinColumn<'_>]) -> Vec<Row<'a>> {
        let mut rows = Vec::with_capacity(take.min(64));
        let mut skip = skip;
        while rows.len() < take && self.advance() {
            if skip != 0 {
                skip -= 1;
                continue;
            }
            rows.push(self.project(projection));
        }
        rows
    }

    fn project(&self, projection: &[JoinColumn<'_>]) -> Row<'a> {
        projection.iter().map(|column| self.value(column)).collect()
    }

    /// Read by occurrence, not by name: a missed LEFT JOIN owns a null
    /// slot even if a different occurrence has the same column.
    fn value(&self, column: &JoinColumn<'_>) -> Option<&'a serde_json::Value> {
        let doc = match column.source {
            0 => &self.primary[self.primary_pos],
            source => {
                let level = source - 1;
                &self.clauses[level].docs[self.frames[level].chosen?]
            }
        };
        doc.get(column.field)
    }
}

type Row<'a> = Vec<Option<&'a serde_json::Value>>;

struct JoinSource<'query> {
    alias: &'query str,
    collection: Arc<CollectionVersion>,
}

#[derive(Clone)]
struct JoinColumn<'query> {
    item: usize,
    source: usize,
    alias: &'query str,
    field: &'query str,
    pg_type: Type,
}

/// Fetch each projected field once, plus any keys used only by ON.
fn build_field_list(
    source: usize,
    projection: &[JoinColumn<'_>],
    aggregates: &[BoundJoinAggregate<'_>],
    joins: &[BoundJoin<'_>],
) -> String {
    let mut fields = RapidHashSet::new();
    fields.extend(
        projection
            .iter()
            .filter(|col| col.source == source)
            .map(|col| col.field),
    );
    fields.extend(aggregates.iter().filter_map(|aggregate| {
        aggregate
            .operand
            .as_ref()
            .filter(|column| column.source == source)
            .map(|column| column.field)
    }));
    if source != 0 {
        fields.insert(joins[source - 1].right_col);
    }
    for join in &joins[source..] {
        if join.left_source == source {
            fields.insert(join.left_col);
        }
    }
    if fields.is_empty() {
        "_docID".to_string()
    } else {
        fields.into_iter().collect::<Vec<_>>().join(" ")
    }
}

fn encode_grouped_join_rows(
    walker: &mut JoinWalker<'_>,
    keys: &[JoinColumn<'_>],
    aggregates: &[BoundJoinAggregate<'_>],
    slots: &[GroupSlot],
    fields: Vec<FieldInfo>,
    skip: usize,
    take: usize,
) -> PgWireResult<Response> {
    // Accumulate complete paths directly; LIMIT and OFFSET apply to groups.
    // The map finds a group's place in first-seen order without scanning.
    let mut groups: Vec<(Row<'_>, Vec<AggregateState>)> = Vec::new();
    let mut positions: RapidHashMap<Row<'_>, usize> = RapidHashMap::new();
    let mut key = Vec::with_capacity(keys.len());
    while walker.advance() {
        key.clear();
        key.extend(
            keys.iter()
                .map(|column| walker.value(column).filter(|value| !value.is_null())),
        );
        let position = match positions.get(&key) {
            Some(&position) => position,
            None => {
                positions.insert(key.clone(), groups.len());
                let states = aggregates.iter().map(AggregateState::new).collect();
                groups.push((std::mem::take(&mut key), states));
                groups.len() - 1
            }
        };
        for (aggregate, state) in aggregates.iter().zip(&mut groups[position].1) {
            let value = aggregate
                .operand
                .as_ref()
                .and_then(|column| walker.value(column));
            state.add(value);
        }
    }

    let schema = Arc::new(fields);
    let mut encoded_rows = Vec::with_capacity(groups.len().saturating_sub(skip).min(take));
    for (key, states) in groups.iter().skip(skip).take(take) {
        let mut encoder = DataRowEncoder::new(schema.clone());
        for (slot, field) in slots.iter().zip(schema.iter()) {
            match slot {
                GroupSlot::Key(index) => {
                    encode::encode_value(&mut encoder, key[*index], field.datatype())?
                }
                GroupSlot::Aggregate(index) => {
                    states[*index].encode(&mut encoder, field.datatype())?
                }
            }
        }
        encoded_rows.push(Ok(encoder.take_row()));
    }

    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(encoded_rows),
    )))
}

struct AggregateState {
    distinct: Option<RapidHashSet<String>>,
    kind: AggregateKind,
}

enum AggregateKind {
    Count {
        all: bool,
        count: i64,
    },
    Sum {
        integer: bool,
        int_sum: i64,
        float_sum: f64,
        seen: bool,
    },
    Avg {
        sum: f64,
        count: i64,
    },
    MinMax {
        max: bool,
        value: Option<ScalarValue>,
    },
}

impl AggregateState {
    fn new(aggregate: &BoundJoinAggregate<'_>) -> Self {
        let kind = match aggregate.func {
            AggFunc::Count => AggregateKind::Count {
                all: aggregate.operand.is_none(),
                count: 0,
            },
            AggFunc::Sum => AggregateKind::Sum {
                integer: aggregate.pg_type == Type::INT8,
                int_sum: 0,
                float_sum: 0.0,
                seen: false,
            },
            AggFunc::Avg => AggregateKind::Avg { sum: 0.0, count: 0 },
            AggFunc::Min => AggregateKind::MinMax {
                max: false,
                value: None,
            },
            AggFunc::Max => AggregateKind::MinMax {
                max: true,
                value: None,
            },
        };
        Self {
            distinct: aggregate.distinct.then(RapidHashSet::default),
            kind,
        }
    }

    fn add(&mut self, value: Option<&Value>) {
        let value = value.filter(|value| !value.is_null());
        if let Some(distinct) = &mut self.distinct {
            if let Some(value) = value {
                if !distinct.insert(value.to_string()) {
                    return;
                }
            }
        }
        match &mut self.kind {
            AggregateKind::Count { all: true, count } => *count += 1,
            AggregateKind::Count { all: false, count } => {
                if value.is_some() {
                    *count += 1;
                }
            }
            AggregateKind::Sum {
                integer,
                int_sum,
                float_sum,
                seen,
            } => {
                let Some(value) = value else {
                    return;
                };
                let Some(number) = value.as_f64() else {
                    return;
                };
                *seen = true;
                *float_sum += number;
                if *integer {
                    *int_sum += value.as_i64().unwrap_or(number as i64);
                }
            }
            AggregateKind::Avg { sum, count } => {
                let Some(value) = value.and_then(Value::as_f64) else {
                    return;
                };
                *sum += value;
                *count += 1;
            }
            AggregateKind::MinMax { max, value: held } => {
                let Some(candidate) = value.and_then(ScalarValue::from_json) else {
                    return;
                };
                if held
                    .as_ref()
                    .is_none_or(|current| candidate.is_better(current, *max))
                {
                    *held = Some(candidate);
                }
            }
        }
    }

    fn encode(&self, encoder: &mut DataRowEncoder, pg_type: &Type) -> PgWireResult<()> {
        match &self.kind {
            AggregateKind::Count { count, .. } => encoder.encode_field(count),
            AggregateKind::Sum {
                integer,
                int_sum,
                float_sum,
                seen,
            } => match (seen, integer) {
                (false, _) => encoder.encode_field(&None::<&str>),
                (true, true) => encoder.encode_field(int_sum),
                (true, false) => encoder.encode_field(float_sum),
            },
            AggregateKind::Avg { sum, count } => {
                if *count > 0 {
                    encoder.encode_field(&(*sum / *count as f64))
                } else {
                    encoder.encode_field(&None::<&str>)
                }
            }
            AggregateKind::MinMax {
                value: Some(value), ..
            } => value.encode(encoder, pg_type),
            AggregateKind::MinMax { value: None, .. } => encoder.encode_field(&None::<&str>),
        }
    }
}

#[derive(Clone)]
enum ScalarValue {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
}

impl ScalarValue {
    fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Number(number) => number
                .as_i64()
                .map(Self::Int)
                .or_else(|| number.as_f64().map(Self::Float)),
            Value::String(text) => Some(Self::Text(text.clone())),
            Value::Bool(value) => Some(Self::Bool(*value)),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(value) => Some(*value as f64),
            Self::Float(value) => Some(*value),
            Self::Text(_) | Self::Bool(_) => None,
        }
    }

    fn is_better(&self, current: &Self, max: bool) -> bool {
        let ordering = match (self, current) {
            (Self::Int(left), Self::Int(right)) => left.partial_cmp(right),
            (Self::Text(left), Self::Text(right)) => left.partial_cmp(right),
            (Self::Bool(left), Self::Bool(right)) => left.partial_cmp(right),
            _ => self.as_f64().partial_cmp(&current.as_f64()),
        };
        match ordering {
            Some(std::cmp::Ordering::Greater) => max,
            Some(std::cmp::Ordering::Less) => !max,
            _ => false,
        }
    }

    fn encode(&self, encoder: &mut DataRowEncoder, pg_type: &Type) -> PgWireResult<()> {
        if *pg_type == Type::INT8 {
            if let Some(value) = self.as_f64() {
                return encoder.encode_field(&(value as i64));
            }
        }
        if *pg_type == Type::FLOAT8 || *pg_type == Type::FLOAT4 {
            if let Some(value) = self.as_f64() {
                return encoder.encode_field(&value);
            }
        }
        match self {
            Self::Int(value) => encoder.encode_field(value),
            Self::Float(value) => encoder.encode_field(value),
            Self::Text(value) => encoder.encode_field(&value.as_str()),
            Self::Bool(value) => encoder.encode_field(value),
        }
    }
}

// After the typed GraphQL _in filter, retain the bridge's exact spelling
// comparison for a numeric key and its text representation. This isn't SQL
// numeric promotion: 1 and 1.0 differ, and large integers never round via f64.
fn values_match(a: Option<&serde_json::Value>, b: Option<&serde_json::Value>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) if !a.is_null() && !b.is_null() => {
            a == b || (a.is_number() || b.is_number()) && value_as_str(a) == value_as_str(b)
        }
        _ => false,
    }
}

fn value_as_str(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        _ => v.to_string(),
    }
}

fn join_fields(projection: &[JoinColumn<'_>]) -> Vec<FieldInfo> {
    projection
        .iter()
        .map(|column| {
            FieldInfo::new(
                column.alias.to_string(),
                None,
                None,
                column.pg_type.clone(),
                FieldFormat::Text,
            )
        })
        .collect()
}

/// Even a page without rows describes the same typed projection.
fn encode_join_rows(rows: &[Row<'_>], fields: Vec<FieldInfo>) -> PgWireResult<Response> {
    let schema = Arc::new(fields);
    let mut encoded_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let mut encoder = DataRowEncoder::new(schema.clone());
        for (idx, field) in schema.iter().enumerate() {
            encode::encode_value(&mut encoder, row[idx], field.datatype())?;
        }
        encoded_rows.push(Ok(encoder.take_row()));
    }

    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(encoded_rows),
    )))
}

#[cfg(test)]
mod tests {
    use super::bind::projection;
    use super::*;
    use crate::bridge::join::JoinOutput;
    use serde_json::json;

    fn selection(sql: &str) -> JoinSelection {
        let crate::bridge::SqlStatement::Join { selection, .. } =
            crate::bridge::sql_to_graphql(sql).unwrap()
        else {
            panic!("expected join")
        };
        selection
    }

    fn source<'a>(alias: &'a str, table: &str, fields: &str) -> JoinSource<'a> {
        let fields = fields
            .split_whitespace()
            .map(|name| {
                schema::FieldDescription::new(
                    name,
                    name,
                    schema::FieldKind::string(),
                    schema::CType::LwwRegister,
                )
            })
            .collect();
        JoinSource {
            alias,
            collection: Arc::new(CollectionVersion::new(
                table,
                "version",
                "collection",
                fields,
            )),
        }
    }

    fn walk_columns(walker: &JoinWalker<'_>) -> Vec<JoinColumn<'static>> {
        std::iter::once("id")
            .chain(
                walker
                    .clauses
                    .iter()
                    .map(|clause| if clause.table == "b" { "v" } else { "w" }),
            )
            .enumerate()
            .map(|(source, field)| JoinColumn {
                item: source,
                source,
                field,
                alias: field,
                pg_type: Type::TEXT,
            })
            .collect()
    }

    fn primary() -> Vec<serde_json::Value> {
        vec![json!({"id": 1}), json!({"id": 2})]
    }

    fn docs() -> Vec<serde_json::Value> {
        vec![
            json!({"pid": 1, "v": "x"}),
            json!({"pid": 1, "v": "y"}),
            json!({"pid": 2, "v": "z"}),
        ]
    }

    fn simple<'a>(docs: &'a [serde_json::Value], join_type: JoinType) -> Vec<JoinRows<'a>> {
        vec![JoinRows {
            table: "b",
            join_type,
            right_col: "pid",
            left_col: "id",
            left_table: "a",
            docs,
        }]
    }

    fn walk<'a>(walker: &mut JoinWalker<'a>, skip: usize, take: usize) -> Vec<Row<'a>> {
        walker.window(skip, take, &walk_columns(walker))
    }

    fn values(rows: &[Row<'_>]) -> Vec<Vec<Option<String>>> {
        rows.iter()
            .map(|row| row.iter().map(|value| value.map(value_as_str)).collect())
            .collect()
    }

    /// The walk visits the same paths, in the same order, that enumerating
    /// the product did.
    #[test]
    fn the_walk_matches_the_materialized_product() {
        let primary = primary();
        let docs = docs();
        let mut walker = JoinWalker::new("a", &primary, simple(&docs, JoinType::Inner));
        assert_eq!(
            values(&walk(&mut walker, 0, usize::MAX)),
            vec![
                vec![Some("1".into()), Some("x".into())],
                vec![Some("1".into()), Some("y".into())],
                vec![Some("2".into()), Some("z".into())],
            ]
        );
    }

    /// A left row with no match appears once, with the joined columns null,
    /// and the walk then continues.
    #[test]
    fn a_left_join_emits_an_unmatched_row_with_null_columns() {
        let primary = primary();
        let docs = vec![json!({"pid": 1, "v": "x"})];
        let mut left = JoinWalker::new("a", &primary, simple(&docs, JoinType::Left));
        assert_eq!(
            values(&walk(&mut left, 0, usize::MAX)),
            vec![
                vec![Some("1".into()), Some("x".into())],
                vec![Some("2".into()), None],
            ]
        );
        let mut inner = JoinWalker::new("a", &primary, simple(&docs, JoinType::Inner));
        assert_eq!(values(&walk(&mut inner, 0, usize::MAX)).len(), 1);
    }

    /// A 64×64 all-match join reaches only its first path at `LIMIT 1`.
    #[test]
    fn a_limit_stops_the_walk_after_its_rows() {
        let pool: Vec<serde_json::Value> = (0..64).map(|id| json!({"id": id, "v": "x"})).collect();
        let clause = JoinRows {
            table: "b",
            join_type: JoinType::Inner,
            right_col: "v",
            left_col: "v",
            left_table: "a",
            docs: &pool,
        };
        let mut walker = JoinWalker::new("a", &pool, vec![clause]);
        assert_eq!(walk(&mut walker, 0, 1).len(), 1);
        assert_eq!(
            walker.visited, 1,
            "only the first of 4,096 matching paths is visited"
        );

        let clause = JoinRows {
            table: "b",
            join_type: JoinType::Inner,
            right_col: "v",
            left_col: "v",
            left_table: "a",
            docs: &pool,
        };
        let mut none = JoinWalker::new("a", &pool, vec![clause]);
        assert!(walk(&mut none, 0, 0).is_empty());
        assert!(!none.started, "LIMIT 0 never starts the walk");
        assert_eq!(none.visited, 0, "LIMIT 0 visits nothing");
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.group_page")]
    fn sql_limit_visits_only_the_needed_database_join_paths() {
        use defra_core::RequestContext;
        use futures::TryStreamExt;
        use nuclei::net::{TcpListener, TcpStream};
        use pgwire::messages::data::DataRow;
        use query::{QueryExecutor, QueryRequest, QueryRunner, StaticCollectionProvider};
        use std::sync::atomic::Ordering;

        const SQL: &str = "SELECT JoinA.label AS a, JoinB.label AS b \
                          FROM JoinA p INNER JOIN JoinB s ON p.bucket = s.bucket";

        async fn rows(
            handler: &DefraQueryHandler,
            client: &mut crate::wire::Connection<()>,
            sql: &str,
        ) -> Vec<DataRow> {
            let Response::Query(mut response) = handler.execute_sql(client, sql).await.unwrap()
            else {
                panic!("expected rows from {sql}");
            };
            response.data_rows().try_collect().await.unwrap()
        }

        let edge = edge::testing::edge();
        edge.block_on(async {
            let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
            let database = Arc::new(db::DB::open_from_arc(store).await.unwrap());
            let versions = database
                .add_collection(
                    &RequestContext::ambient(),
                    "type JoinA { bucket: String label: String empty: String }
                     type JoinB { bucket: String label: String }
                     type JoinNumber { ordinal: Int label: String }",
                )
                .await
                .unwrap();
            let runner = Arc::new(
                QueryRunner::new(
                    db::AutoCommitFetcher::new(database.clone()),
                    versions.clone(),
                )
                .with_mutator(Arc::new(
                    db::write::autocommit::AutoCommitMutator::new(database),
                )),
            );
            let input = (0..8)
                .map(|id| format!(r#"{{ bucket: "same\"key", label: "{id}" }}"#))
                .collect::<Vec<_>>()
                .join(", ");
            for table in ["JoinA", "JoinB"] {
                let result = runner
                    .execute(QueryRequest::new(format!(
                        "mutation {{ create_{table}(input: [{input}]) {{ label }} }}"
                    )))
                    .await;
                assert!(!result.has_errors(), "{:?}", result.errors);
            }
            let result = runner
                .execute(QueryRequest::new(
                    r#"mutation { create_JoinNumber(input: [{ ordinal: 3, label: "three" }]) { ordinal } }"#.to_owned(),
                ))
                .await;
            assert!(!result.has_errors(), "{:?}", result.errors);
            let handler = DefraQueryHandler::new(
                runner,
                Arc::new(StaticCollectionProvider::new(versions)),
                None,
            );
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _socket = TcpStream::connect(listener.get_ref().local_addr().unwrap())
                .await
                .unwrap();
            let (socket, peer) = listener.accept().await.unwrap();
            let mut client = crate::wire::Connection::new(socket, peer);

            for (table, key, expected) in [("JoinB", "label", "3"), ("JoinNumber", "ordinal", "three")] {
                let sql = format!("SELECT s.label FROM JoinNumber p LEFT JOIN {table} s ON p.ordinal = s.{key}");
                let data = rows(&handler, &mut client, &sql).await;
                assert_eq!(data.len(), 1);
                assert_eq!(&data[0].data[4..], expected.as_bytes());
            }
            let wildcard = "SELECT JoinA.label AS k, s.* FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket";
            let fields = handler.build_field_infos_for_describe(&format!("{wildcard} LIMIT $1")).await.unwrap();
            assert_eq!(fields.iter().map(FieldInfo::name).collect::<Vec<_>>(), ["k", "_docID", "bucket", "label"]);
            for suffix in ["LIMIT 0", "OFFSET 64", "LIMIT 1"] {
                let Response::Query(mut response) = handler.execute_sql(&mut client, &format!("{wildcard} {suffix}")).await.unwrap() else {
                    panic!("expected rows");
                };
                assert_eq!(*response.row_schema(), fields);
                let data: Vec<DataRow> = response.data_rows().try_collect().await.unwrap();
                if suffix == "LIMIT 1" {
                    assert_eq!(data[0].field_count, 4);
                    assert!(!data[0].data.ends_with(&(-1i32).to_be_bytes()));
                } else {
                    assert!(data.is_empty());
                }
            }
            let reads = handler.join_reads.load(Ordering::Relaxed);
            let missing = "Cannot query field \"nonexistent\" on type \"JoinB\".";
            for (sql, code, message) in [
                ("SELECT s.nonexistent FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket", "XX000", missing),
                ("SELECT p.label, s.nonexistent FROM JoinA p LEFT JOIN JoinB s ON p.empty = s.bucket", "XX000", missing),
                ("SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.empty = s.nonexistent", "XX000", missing),
                ("SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.nonexistent = s.bucket", "XX000", "Cannot query field \"nonexistent\" on type \"JoinA\"."),
                ("SELECT COUNT(*) FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket GROUP BY s.nonexistent", "XX000", missing),
                ("SELECT n.label, COUNT(*) FROM JoinA p LEFT JOIN Nope n ON p.bucket = n.bucket GROUP BY n.label", "42P01", "relation \"Nope\" does not exist"),
                ("SELECT p.label, missing.* FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket", "42P01", "relation \"missing\" does not exist"),
                ("SELECT JoinA.label FROM JoinA p LEFT JOIN JoinA q ON p.bucket = q.bucket", "42702", "column reference \"JoinA.label\" is ambiguous"),
                ("SELECT p.label, s.label, COUNT(*) FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket GROUP BY s.label", "42803", "column \"label\" must appear in the GROUP BY clause or be used in an aggregate function"),
            ] {
                for suffix in ["", " LIMIT 0"] {
                    let Err(PgWireError::UserError(error)) = handler.execute_sql(&mut client, &format!("{sql}{suffix}")).await else {
                        panic!("expected {code} for {sql}{suffix}");
                    };
                    assert_eq!((error.code.as_str(), error.message.as_str()), (code, message));
                }
                let Err(PgWireError::UserError(error)) = handler.build_field_infos_for_describe(&format!("{sql} LIMIT $1")).await else {
                    panic!("expected Describe to reject {sql}");
                };
                assert_eq!((error.code.as_str(), error.message.as_str()), (code, message));
            }
            assert_eq!(handler.join_reads.load(Ordering::Relaxed), reads);

            // Parentheses must not hide the join from Describe: it answers
            // what Execute emits, down to the key's declared type.
            let typed = "SELECT n.ordinal FROM JoinA p LEFT JOIN JoinNumber n \
                         ON p.bucket = n.label";
            let plain = handler
                .build_field_infos_for_describe(&format!("{typed} LIMIT $1"))
                .await
                .unwrap();
            let nested = handler
                .build_field_infos_for_describe(&format!("({typed}) LIMIT $1"))
                .await
                .unwrap();
            assert_eq!(*plain[0].datatype(), Type::INT8);
            assert_eq!(nested, plain);

            let all = rows(&handler, &mut client, SQL).await;
            assert_eq!(all.len(), 64);
            assert_eq!(all[0].field_count, 2);
            assert_eq!(handler.join_visits.load(Ordering::Relaxed), 64);
            for (suffix, expected, budget) in [
                ("LIMIT 1", &all[..1], 1),
                ("LIMIT 1 OFFSET 2", &all[2..3], 3),
                ("LIMIT 0 OFFSET 2", &all[..0], 0),
            ] {
                assert_eq!(
                    rows(&handler, &mut client, &format!("{SQL} {suffix}"))
                        .await
                        .as_slice(),
                    expected
                );
                assert_eq!(
                    handler.join_visits.load(Ordering::Relaxed),
                    budget,
                    "{suffix}"
                );
            }

            let grouped = "SELECT a.label, COUNT(*) AS n FROM JoinA AS a \
                           INNER JOIN JoinB AS b ON a.bucket = b.bucket GROUP BY a.label";
            let groups = rows(&handler, &mut client, grouped).await;
            assert_eq!(groups.len(), 8);
            let page = rows(
                &handler,
                &mut client,
                &format!("{grouped} LIMIT 1 OFFSET 2"),
            )
            .await;
            assert_eq!(page, &groups[2..3]);
            assert_eq!(handler.join_visits.load(Ordering::Relaxed), 64);
            let by_right = "SELECT s.label AS bucket, COUNT(*) AS n FROM JoinA p \
                LEFT JOIN JoinB s ON s.bucket = p.bucket GROUP BY s.label";
            let header = handler.build_field_infos_for_describe(&format!("{by_right} LIMIT $1")).await.unwrap();
            assert_eq!(header.iter().map(FieldInfo::name).collect::<Vec<_>>(), ["bucket", "n"]);
            let Response::Query(mut response) = handler.execute_sql(&mut client, by_right).await.unwrap() else {
                panic!("expected grouped result")
            };
            assert_eq!(*response.row_schema(), header);
            let mut data: Vec<DataRow> = response.data_rows().try_collect().await.unwrap();
            data.sort_by(|a, b| a.data.cmp(&b.data));
            assert_eq!(data.len(), 8);
            for (index, row) in data.iter().enumerate() {
                assert_eq!(row.data.as_ref(), &[0,0,0,1,b'0'+index as u8,0,0,0,1,b'8']);
            }
            let reads = handler.join_reads.load(Ordering::Relaxed);
            for query in [SQL, grouped] {
                let empty = rows(&handler, &mut client, &format!("{query} LIMIT 0")).await;
                assert!(empty.is_empty());
                assert_eq!(handler.join_visits.load(Ordering::Relaxed), 0);
                assert_eq!(handler.join_reads.load(Ordering::Relaxed), reads);
            }
        })
        .unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.group_page")]
    fn a_miss_groups_with_null_but_not_empty_text() {
        use futures::{FutureExt, TryStreamExt};

        let parents = [json!({"x":"a"}), json!({"x":"b"}), json!({"x":"c"})];
        let passes = [
            json!({"id":"b", "label":""}),
            json!({"id":"c", "label":null}),
        ];
        let mut walker = JoinWalker::new("P", &parents, vec![left("s", &passes)]);
        let sources = [
            source("P", "People", "x"),
            source("s", "Passes", "id label"),
        ];
        let query = selection("SELECT s.label AS bucket, COUNT(*) AS n FROM People P LEFT JOIN Passes s ON P.x = s.id GROUP BY s.label");
        let plan = JoinPlan::bind(&sources, &query).unwrap();
        let Response::Query(mut response) = encode_grouped_join_rows(
            &mut walker,
            &plan.columns,
            &plan.aggregates,
            &plan.group_slots,
            plan.fields,
            0,
            usize::MAX,
        )
        .unwrap() else {
            panic!("expected groups")
        };
        assert_eq!(response.row_schema()[0].name(), "bucket");
        let rows: Vec<_> = response
            .data_rows()
            .try_collect()
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(rows.len(), 2);
        // A length of -1 is NULL; zero is a present string with no bytes.
        assert_eq!(rows[0].data.as_ref(), b"\xff\xff\xff\xff\0\0\0\x012");
        assert_eq!(rows[1].data.as_ref(), b"\0\0\0\0\0\0\0\x011");
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.aggregates")]
    fn aggregate_state_counts_paths_and_ignores_null_operands() {
        let operand = || JoinColumn {
            item: 0,
            source: 0,
            alias: "score",
            field: "score",
            pg_type: Type::INT8,
        };
        let aggregate = |func, operand| BoundJoinAggregate {
            func,
            operand,
            pg_type: Type::INT8,
            distinct: false,
        };

        let mut count_all = AggregateState::new(&aggregate(AggFunc::Count, None));
        count_all.add(Some(&json!(1)));
        count_all.add(None);
        count_all.add(Some(&Value::Null));
        assert!(matches!(
            count_all.kind,
            AggregateKind::Count {
                all: true,
                count: 3
            }
        ));

        let mut count_column = AggregateState::new(&aggregate(AggFunc::Count, Some(operand())));
        count_column.add(Some(&json!(1)));
        count_column.add(None);
        count_column.add(Some(&Value::Null));
        assert!(matches!(
            count_column.kind,
            AggregateKind::Count {
                all: false,
                count: 1
            }
        ));

        let mut sum = AggregateState::new(&aggregate(AggFunc::Sum, Some(operand())));
        sum.add(None);
        sum.add(Some(&Value::Null));
        sum.add(Some(&json!(4)));
        sum.add(Some(&json!(9)));
        assert!(matches!(
            sum.kind,
            AggregateKind::Sum {
                integer: true,
                int_sum: 13,
                seen: true,
                ..
            }
        ));

        let mut average = AggregateState::new(&aggregate(AggFunc::Avg, Some(operand())));
        average.add(Some(&json!(4)));
        average.add(None);
        average.add(Some(&json!(9)));
        match average.kind {
            AggregateKind::Avg { sum, count } => {
                assert_eq!(sum, 13.0);
                assert_eq!(count, 2);
            }
            _ => panic!("expected AVG state"),
        }

        let mut empty_sum = AggregateState::new(&aggregate(AggFunc::Sum, Some(operand())));
        empty_sum.add(None);
        empty_sum.add(Some(&Value::Null));
        assert!(matches!(
            empty_sum.kind,
            AggregateKind::Sum { seen: false, .. }
        ));
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn a_float_slot_keeps_its_type_across_misses_and_integral_samples() {
        use futures::{FutureExt, TryStreamExt};

        let reading = query::parse_sdl("type Reading { id: String price: Float }")
            .unwrap()
            .remove(0);
        let sources = [
            source("p", "Person", "x"),
            JoinSource {
                alias: "r",
                collection: Arc::new(reading),
            },
        ];
        let items = [JoinOutput::Field {
            table: Some("Reading".into()),
            field: "price".into(),
            alias: "v".into(),
        }];
        let columns = projection(&sources, &items).unwrap();
        let parents = [json!({"x":"a"}), json!({"x":"b"}), json!({"x":"c"})];
        let readings = [json!({"id":"b", "price":1}), json!({"id":"c", "price":1.5})];
        let mut walker = JoinWalker::new("P", &parents, vec![left("r", &readings)]);
        let rows = walker.window(0, 3, &columns);
        for page in [&rows[..], &rows[..1], &rows[..0]] {
            let Response::Query(mut response) =
                encode_join_rows(page, join_fields(&columns)).unwrap()
            else {
                panic!("expected query");
            };
            let fields = response.row_schema();
            assert_eq!(fields.len(), 1);
            assert_eq!(fields[0].name(), "v");
            assert_eq!(*fields[0].datatype(), Type::FLOAT8);
            let encoded: Vec<_> = response
                .data_rows()
                .try_collect()
                .now_or_never()
                .unwrap()
                .unwrap();
            assert_eq!(encoded.len(), page.len());
            if page.len() == 3 {
                assert_eq!(encoded[0].data.as_ref(), &(-1i32).to_be_bytes());
                assert_eq!(&encoded[2].data[4..], b"1.5");
            }
        }

        let query = selection("SELECT COUNT(*) AS n, r.price AS v FROM Person p LEFT JOIN Reading r ON p.x = r.id GROUP BY r.price");
        let plan = JoinPlan::bind(&sources, &query).unwrap();
        let mut walker = JoinWalker::new("P", &parents, vec![left("r", &readings)]);
        let Response::Query(mut response) = encode_grouped_join_rows(
            &mut walker,
            &plan.columns,
            &plan.aggregates,
            &plan.group_slots,
            plan.fields,
            0,
            usize::MAX,
        )
        .unwrap() else {
            panic!("expected groups");
        };
        let fields = response.row_schema();
        assert_eq!(
            fields.iter().map(FieldInfo::name).collect::<Vec<_>>(),
            ["n", "v"]
        );
        assert_eq!(*fields[0].datatype(), Type::INT8);
        assert_eq!(*fields[1].datatype(), Type::FLOAT8);
        let grouped: Vec<_> = response
            .data_rows()
            .try_collect()
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0].data.as_ref(), b"\0\0\0\x011\xff\xff\xff\xff");
        assert_eq!(grouped[2].data.as_ref(), b"\0\0\0\x011\0\0\0\x031.5");
    }

    /// A parenthesised join is still a join: Describe reads the same SELECT
    /// Execute does, so its slot types are the ones a row will carry.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn a_parenthesised_join_describes_the_columns_it_executes() {
        use crate::bridge::join::joined_select;

        let sql =
            "(SELECT n.ordinal FROM JoinA p LEFT JOIN JoinNumber n ON p.bucket = n.label) LIMIT $1";
        let statement = crate::bridge::first_statement(sql).unwrap();
        let sqlparser::ast::Statement::Query(query) = statement else {
            panic!("expected a query")
        };
        let select =
            joined_select(query.body.as_ref()).expect("the join is inside the parentheses");
        assert_eq!(select.from[0].joins.len(), 1);
    }

    /// A select without a join is not one, so Describe keeps its own path.
    #[test]
    fn a_plain_select_is_not_a_join_to_describe() {
        use crate::bridge::join::joined_select;

        let sql = "SELECT name FROM User";
        let statement = crate::bridge::first_statement(sql).unwrap();
        let sqlparser::ast::Statement::Query(query) = statement else {
            panic!("expected a query")
        };
        assert!(joined_select(query.body.as_ref()).is_none());
    }

    /// `OFFSET` skips whole paths and keeps their order.
    #[test]
    fn an_offset_skips_complete_paths_in_order() {
        let primary = primary();
        let docs = docs();
        let mut walker = JoinWalker::new("a", &primary, simple(&docs, JoinType::Inner));
        let all = values(&walk(&mut walker, 0, usize::MAX));
        let mut walker = JoinWalker::new("a", &primary, simple(&docs, JoinType::Inner));
        assert_eq!(values(&walk(&mut walker, 1, 1)), vec![all[1].clone()]);
    }

    /// Empty inputs: an empty primary emits nothing, an empty joined table
    /// emits nothing for INNER, and one null extension per primary row for
    /// LEFT.
    #[test]
    fn empty_inputs_emit_only_what_the_join_type_allows() {
        let none: Vec<serde_json::Value> = Vec::new();
        let docs = docs();
        let mut inner = JoinWalker::new("a", &none, simple(&docs, JoinType::Inner));
        assert!(walk(&mut inner, 0, usize::MAX).is_empty());

        let primary = primary();
        let mut left = JoinWalker::new("a", &primary, simple(&none, JoinType::Left));
        let out = walk(&mut left, 0, usize::MAX);
        assert_eq!(out.len(), 2, "one null extension per primary row");
        assert!(out.iter().all(|row| row[1].is_none()));
        let mut inner = JoinWalker::new("a", &primary, simple(&none, JoinType::Inner));
        assert!(walk(&mut inner, 0, usize::MAX).is_empty());
    }

    /// A quoted `*` is an occurrence name: `"*".name` reads that table alone,
    /// and `"*".*` expands it alone, while a bare `*` still spans both.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn a_quoted_star_qualifier_binds_only_its_own_table() {
        let mut sources = [source("*", "People", "x name"), source("s", "Passes", "id")];
        sources[0].collection = Arc::new(
            query::parse_sdl("type People { x: String name: String }")
                .unwrap()
                .remove(0),
        );

        let quoted_name = [JoinOutput::Field {
            table: Some("*".into()),
            field: "name".into(),
            alias: "name".into(),
        }];
        let columns = projection(&sources, &quoted_name).unwrap();
        assert_eq!(columns.len(), 1, "only the named occurrence is bound");
        assert_eq!(columns[0].source, 0);
        assert_eq!(columns[0].field, "name");

        let quoted_wildcard = [JoinOutput::QualifiedWildcard("*".into())];
        let columns = projection(&sources, &quoted_wildcard).unwrap();
        assert!(
            columns.iter().all(|column| column.source == 0),
            "`\"*\".*` expands its own table only"
        );

        let bare = [JoinOutput::Wildcard];
        let columns = projection(&sources, &bare).unwrap();
        assert!(columns.iter().any(|column| column.source == 1));
        assert!(columns.iter().any(|column| column.source == 0));
    }

    /// A quoted `*` that no table carries still reports a missing relation
    /// rather than silently expanding a wildcard.
    #[test]
    fn a_quoted_star_without_a_match_is_a_missing_relation() {
        let sources = [source("People", "People", "x"), source("s", "Passes", "id")];
        let selected = [JoinOutput::QualifiedWildcard("*".into())];
        let Err(PgWireError::UserError(error)) = projection(&sources, &selected) else {
            panic!("expected a missing relation");
        };
        assert_eq!(error.code.as_str(), "42P01");
        assert_eq!(error.message.as_str(), r#"relation "*" does not exist"#);
    }

    /// A downstream join reads the latest matched binding of a repeated
    /// table name, or the earlier binding if the latest LEFT join misses.
    #[test]
    fn a_repeated_table_name_resolves_to_the_latest_matched_row() {
        let first = [
            json!({"pid": 1, "v": "x", "k": "first"}),
            json!({"pid": 2, "v": "unmatched", "k": "first"}),
        ];
        let second = [json!({"v": "x", "k": "second"})];
        let third = [
            json!({"k": "first", "w": "earlier"}),
            json!({"k": "second", "w": "latest"}),
        ];
        let clauses = vec![
            JoinRows {
                table: "b",
                join_type: JoinType::Inner,
                right_col: "pid",
                left_col: "id",
                left_table: "a",
                docs: &first,
            },
            JoinRows {
                table: "b",
                join_type: JoinType::Left,
                right_col: "v",
                left_col: "v",
                left_table: "b",
                docs: &second,
            },
            JoinRows {
                table: "c",
                join_type: JoinType::Inner,
                right_col: "k",
                left_col: "k",
                left_table: "b",
                docs: &third,
            },
        ];
        let primary = primary();
        let mut walker = JoinWalker::new("a", &primary, clauses);
        let rows = walk(&mut walker, 0, usize::MAX);
        let from_c: Vec<_> = rows
            .iter()
            .map(|row| row[3].and_then(serde_json::Value::as_str))
            .collect();
        assert_eq!(from_c, [Some("latest"), Some("earlier")]);
    }

    /// A second clause reads its key from the first clause's matched row, and
    /// the walk nests inside it rather than starting over.
    #[test]
    fn a_chained_clause_reads_its_key_from_the_previous_table() {
        let primary = primary();
        let docs = docs();
        let inner = vec![json!({"v": "x", "w": "p"}), json!({"v": "x", "w": "q"})];
        let clauses = vec![
            JoinRows {
                table: "b",
                join_type: JoinType::Inner,
                right_col: "pid",
                left_col: "id",
                left_table: "a",
                docs: &docs,
            },
            JoinRows {
                table: "c",
                join_type: JoinType::Inner,
                right_col: "v",
                left_col: "v",
                left_table: "b",
                docs: &inner,
            },
        ];
        let mut walker = JoinWalker::new("a", &primary, clauses);
        let mut pairs = Vec::new();
        let projection = walk_columns(&walker);
        while walker.advance() {
            let row = walker.project(&projection);
            let text: Vec<String> = row[1..]
                .iter()
                .filter_map(|value| value.map(value_as_str))
                .collect();
            pairs.push(text.join(":"));
        }
        // Only the `x` match of `b` has rows in `c`, and it has two, in the
        // inner table's order.
        assert_eq!(pairs, vec!["x:p", "x:q"]);
    }

    fn header<'a>(columns: &[JoinColumn<'a>]) -> Vec<&'a str> {
        columns.iter().map(|column| column.alias).collect()
    }

    fn left<'a>(table: &'a str, docs: &'a [serde_json::Value]) -> JoinRows<'a> {
        JoinRows {
            table,
            docs,
            join_type: JoinType::Left,
            right_col: "id",
            left_col: "x",
            left_table: "P",
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn interleaved_items_keep_select_order_across_a_limited_left_join() {
        let selected = vec![
            JoinOutput::Field {
                table: Some("S".into()),
                field: "id".into(),
                alias: "id".into(),
            },
            JoinOutput::Field {
                table: Some("P".into()),
                field: "x".into(),
                alias: "id".into(),
            },
            JoinOutput::QualifiedWildcard("S".into()),
        ];
        let parents = [json!({"x":"miss"}), json!({"x":"7"})];
        let sessions = [json!({"id":"7"}), json!({"id":"8","z":"later"})];
        let mut walker = JoinWalker::new("P", &parents, vec![left("S", &sessions)]);
        let sources = [source("P", "P", "x"), source("S", "S", "id z")];
        let columns = projection(&sources, &selected).unwrap();
        assert_eq!(header(&columns), ["id", "id", "id", "z"]);
        assert_eq!(
            walker.window(0, 1, &columns)[0],
            [None, parents[0].get("x"), None, None]
        );
        assert_eq!(walker.visited, 1);
    }

    /// Hits and misses fill the same slots from the declared schema.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn a_left_join_miss_pads_the_projection_a_hit_fills() {
        let all_columns = vec![
            JoinOutput::Field {
                table: Some("P".into()),
                field: "id".into(),
                alias: "id".into(),
            },
            JoinOutput::QualifiedWildcard("P".into()),
            JoinOutput::QualifiedWildcard("S".into()),
        ];
        let sessions = vec![
            json!({"pid": "2", "sid": "7", "title": "one"}),
            json!({"pid": "2", "sid": "8", "title": "two"}),
        ];
        let parents = [json!({"id":"1"}), json!({"id":"2"})];
        let clause = JoinRows {
            left_col: "id",
            right_col: "pid",
            ..left("S", &sessions)
        };
        let mut walker = JoinWalker::new("P", &parents, vec![clause]);
        let sources = [source("P", "P", "id"), source("S", "S", "pid sid title")];
        let columns = projection(&sources, &all_columns).unwrap();
        assert_eq!(header(&columns), ["id", "id", "pid", "sid", "title"]);
        let rows = walker.window(0, 2, &columns);
        assert_eq!(rows[0].len(), rows[1].len(), "a miss pads what a hit fills");
        assert_eq!(rows[0].len(), columns.len());
        assert_eq!(rows[0][2..], [None, None, None]);
        assert_eq!(
            rows[1][2..],
            [
                sessions[0].get("pid"),
                sessions[0].get("sid"),
                sessions[0].get("title")
            ]
        );
    }

    /// A table joined twice under the same name contributes one projection per
    /// occurrence, not one per wildcard marker: the header is `x, y, id, id`,
    /// and the second occurrence's miss pads its own `id`.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn a_repeated_left_join_wildcard_expands_each_occurrence_once() {
        // `p(x, y) JOIN s(id) ON … LEFT JOIN s(id) ON …`, spelled as two
        // occurrences of the same table.
        let query =
            selection("SELECT * FROM P LEFT JOIN S ON P.y = S.id LEFT JOIN S ON P.x = S.id");
        let parents = vec![json!({"x": "1", "y": "7"})];
        let sessions = vec![json!({"id": "7"})];

        let first = JoinRows {
            left_col: "y",
            ..left("S", &sessions)
        };
        let mut walker = JoinWalker::new("P", &parents, vec![first, left("S", &sessions)]);
        let sources = [
            source("P", "P", "x y"),
            source("S", "S", "id"),
            source("S", "S", "id"),
        ];
        let columns = JoinPlan::bind(&sources, &query).unwrap().columns;
        assert_eq!(header(&columns), ["x", "y", "id", "id"]);
        let rows = walker.window(0, 1, &columns);
        assert_eq!(rows[0][2..], [sessions[0].get("id"), None]);
    }

    /// Through the real row builder: aliased occurrences, a chained join and
    /// a miss before a hit keep every slot with the value its occurrence read.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn aliased_left_join_preserves_slots_through_a_chained_join() {
        let query = selection(
            "SELECT p.x, s.*, s.*, t.label, u.code FROM parent AS p
             LEFT JOIN s ON p.x = s.id
             LEFT JOIN s AS t ON p.y = t.id
             LEFT JOIN u ON t.uid = u.id",
        );
        // Two parents: the first `t` misses (`p.y` matches nothing), the
        // second hits and chains to `u`.
        let primary_docs = vec![
            json!({"x": "7", "y": "miss"}),
            json!({"x": "7", "y": "hit"}),
        ];
        let s_docs = vec![json!({"id": "7"})];
        // Fetched with the fields the query needs, `uid` included: a fetch
        // that omitted it would leave this occurrence unlinked.
        let sources = [
            source("p", "parent", "x y"),
            source("s", "s", "id"),
            source("t", "s", "id label uid"),
            source("u", "u", "id code"),
        ];
        let JoinPlan {
            columns,
            aggregates,
            joins,
            ..
        } = JoinPlan::bind(&sources, &query).unwrap();
        let t_fields = build_field_list(2, &columns, &aggregates, &joins);
        assert!(
            t_fields.split_whitespace().any(|f| f == "uid"),
            "{t_fields}"
        );
        let t_docs = vec![json!({"id": "hit", "label": "label-a", "uid": "9"})];
        let u_docs = vec![json!({"id": "9", "code": "code-z"})];
        let documents = [primary_docs, s_docs, t_docs, u_docs];
        let mut walker = JoinWalker::from_joins(&sources, &joins, &documents);
        let rows = walker.window(0, usize::MAX, &columns);
        assert_eq!(header(&columns), ["x", "id", "id", "label", "code"]);
        assert_eq!(rows.len(), 2);

        let values = |row: &Row<'_>| -> Vec<String> {
            row.iter()
                .map(|value| value.map(|v| v.to_string()).unwrap_or_default())
                .collect()
        };
        assert_eq!(
            values(&rows[0]),
            ["\"7\"", "\"7\"", "\"7\"", "", ""],
            "the miss pads `label` and `code`, not `s`'s slots"
        );
        assert_eq!(
            values(&rows[1]),
            ["\"7\"", "\"7\"", "\"7\"", "\"label-a\"", "\"code-z\""]
        );
    }

    /// An aliased occurrence fetches its own columns and its own key: the
    /// field list is looked up by the name the query uses, not the table's.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn an_aliased_occurrence_fetches_its_own_columns_and_key() {
        let query = selection(
            "SELECT p.x, s.*, t.label, u.code FROM parent AS p
             LEFT JOIN s ON p.x = s.id
             LEFT JOIN s AS t ON p.y = t.id
             LEFT JOIN u ON t.uid = u.id",
        );
        // `s` and `t` read the same table but neither borrows the other's
        // columns; `t` carries its own select item and its own key.
        let sources = [
            source("p", "parent", "x y"),
            source("s", "s", "id label uid extra"),
            source("t", "s", "id label uid extra"),
            source("u", "u", "id code"),
        ];
        let JoinPlan {
            columns,
            aggregates,
            joins,
            ..
        } = JoinPlan::bind(&sources, &query).unwrap();
        let s_fields = build_field_list(1, &columns, &aggregates, &joins);
        let t_fields = build_field_list(2, &columns, &aggregates, &joins);
        assert!(s_fields.split_whitespace().any(|f| f == "extra"));
        assert!(!t_fields.split_whitespace().any(|f| f == "extra"));
        assert_ne!(s_fields, t_fields);
        assert!(t_fields.split_whitespace().any(|f| f == "label"));
        assert!(
            t_fields.split_whitespace().any(|f| f == "id"),
            "the occurrence's own join key is fetched, whatever the table: {t_fields}"
        );
        assert!(!t_fields.split_whitespace().any(|f| f == "x"));
        assert!(s_fields.split_whitespace().any(|f| f == "id"));

        // A chained join's key is fetched for the occurrence it reads from:
        // `u` needs `t`'s `uid`, and `t` is a different occurrence of `s`.
        assert_eq!(sources[joins[2].left_source].alias, "t");
        let u_fields = build_field_list(3, &columns, &aggregates, &joins);
        assert!(
            u_fields.split_whitespace().any(|f| f == "code"),
            "the select item is fetched: {u_fields}"
        );
        assert!(u_fields.split_whitespace().any(|f| f == "id"));
        assert!(
            t_fields.split_whitespace().any(|f| f == "uid"),
            "`t`'s own key, needed by the chained join, is fetched: {t_fields}"
        );

        // The primary's own marker belongs to its alias.
        let primary = build_field_list(0, &columns, &aggregates, &joins);
        assert!(primary.split_whitespace().any(|f| f == "x"));
    }

    /// Two joins of one table under different aliases are different
    /// projections: `s.*, s.*` names `s` alone, so the aliased `t` occurrence
    /// pads nothing and cannot take a slot the query asked `s` for.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn an_aliased_join_does_not_take_another_occurrences_slot() {
        // `SELECT s.*, s.* FROM p LEFT JOIN s ON p.x = s.id
        //  LEFT JOIN s AS t ON p.y = t.id`, with `p.y` unmatched.
        let all_columns = vec![
            JoinOutput::QualifiedWildcard("s".into()),
            JoinOutput::QualifiedWildcard("s".into()),
        ];
        let sessions = vec![json!({"id": "7"})];

        let parents = [json!({"x":"7","y":"miss"})];
        let clauses = vec![
            left("s", &sessions),
            JoinRows {
                left_col: "y",
                ..left("t", &sessions)
            },
        ];
        let mut walker = JoinWalker::new("P", &parents, clauses);
        let sources = [
            source("P", "P", "x y"),
            source("s", "s", "id"),
            source("t", "s", "id"),
        ];
        let columns = projection(&sources, &all_columns).unwrap();
        assert_eq!(header(&columns), ["id", "id"]);
        assert!(
            columns.iter().all(|column| column.source == 1),
            "the aliased occurrence was not selected"
        );
        let rows = walker.window(0, 1, &columns);
        assert_eq!(rows[0], [sessions[0].get("id"), sessions[0].get("id")]);
    }

    /// An explicit `s.*, s.*` names two items over a *single* join of `s`:
    /// both belong to that one occurrence, so it carries `id` twice.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn a_repeated_qualified_wildcard_preserves_both_projections() {
        // `SELECT s.*, s.* FROM p LEFT JOIN s ON p.x = s.id`
        let all_columns = vec![
            JoinOutput::QualifiedWildcard("P".into()),
            JoinOutput::QualifiedWildcard("S".into()),
            JoinOutput::QualifiedWildcard("S".into()),
        ];
        let sessions = vec![json!({"id": "7"})];

        let parents = [json!({"x":"7"}), json!({"x":"miss"})];
        let mut walker = JoinWalker::new("P", &parents, vec![left("S", &sessions)]);
        let sources = [source("P", "P", "x"), source("S", "S", "id")];
        let columns = projection(&sources, &all_columns).unwrap();
        assert_eq!(header(&columns), ["x", "id", "id"]);
        let rows = walker.window(0, 2, &columns);
        assert_eq!(rows[0][1..], [sessions[0].get("id"), sessions[0].get("id")]);
        assert_eq!(rows[1][1..], [None, None]);
    }

    /// A table the join fetched nothing from still names every field the query
    /// asked for — `_docID` included, which can be the join key itself — so a
    /// `LEFT JOIN` miss cannot shrink the response or lose a column.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.width")]
    fn an_empty_join_side_still_resolves_its_requested_fields() {
        let all_columns = vec![JoinOutput::QualifiedWildcard("S".into())];
        let parents = [json!({"x":"7"})];
        let mut walker = JoinWalker::new("P", &parents, vec![left("S", &[])]);
        let sources = [source("P", "P", "x"), source("S", "S", "_docID title pid")];
        let columns = projection(&sources, &all_columns).unwrap();
        assert_eq!(header(&columns), ["_docID", "title", "pid"]);
        assert_eq!(walker.window(0, 1, &columns)[0], [None, None, None]);
    }
}
