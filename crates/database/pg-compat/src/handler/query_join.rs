use std::sync::Arc;

use futures::stream;
use identity::auth::Caller;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::api::Type;
use pgwire::error::PgWireResult;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use tracing::debug;

use crate::bridge::{AggFunc, AggregateExpr, JoinClause, JoinType};
use crate::encode;

use super::{pg_error, DefraQueryHandler};

impl DefraQueryHandler {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_join(
        &self,
        primary_table: &str,
        joins: &[JoinClause],
        filter: Option<&str>,
        _order: Option<&str>,
        limit: Option<&str>,
        _offset: Option<&str>,
        all_select_columns: &[(String, String, String)],
        group_columns: &[String],
        group_aggregates: &[AggregateExpr],
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        // Build field lists for each table (need join keys + selected fields)
        let primary_fields = build_field_list(primary_table, all_select_columns, joins, true);
        let mut joined_field_lists: Vec<(String, String)> = Vec::new();
        for jc in joins {
            let fields = build_field_list(&jc.table_name, all_select_columns, joins, false);
            joined_field_lists.push((jc.table_name.clone(), fields));
        }

        // 1. Query the primary table (LIMIT/OFFSET applied post-join)
        let mut primary_args = Vec::new();
        if let Some(f) = filter {
            primary_args.push(format!("filter: {{{}}}", f));
        }

        let primary_args_str = if primary_args.is_empty() {
            String::new()
        } else {
            format!("({})", primary_args.join(", "))
        };

        let primary_graphql = format!(
            "query {{ {}{} {{ {} }} }}",
            primary_table, primary_args_str, primary_fields
        );

        debug!(graphql = %primary_graphql, "JOIN: querying primary table");

        let primary_response = self
            .execute_graphql(&primary_graphql, txn_id, caller)
            .await?;

        if primary_response.has_errors() {
            return Err(pg_error(
                "XX000",
                format!(
                    "JOIN primary query failed: {}",
                    super::format_errors(&primary_response.errors)
                ),
            ));
        }

        let primary_docs = primary_response
            .data
            .as_ref()
            .and_then(|d| d.get(primary_table))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        debug!(count = primary_docs.len(), "JOIN: primary docs fetched");

        // 2. For each join, query the joined table.
        //    Track all fetched docs by table so chained joins can source
        //    join keys from a previously-joined table (not just the primary).
        let mut table_docs: RapidHashMap<String, Vec<serde_json::Value>> = RapidHashMap::new();
        table_docs.insert(primary_table.to_string(), primary_docs.clone());

        let mut join_results: Vec<(String, JoinType, String, String, Vec<serde_json::Value>)> =
            Vec::new();

        for jc in joins {
            let source_table = jc.left_table.as_deref().unwrap_or(primary_table);
            let source_docs = table_docs.get(source_table).cloned().unwrap_or_default();

            let join_values: Vec<String> = source_docs
                .iter()
                .filter_map(|doc| {
                    doc.get(&jc.left_col).and_then(|v| match v {
                        serde_json::Value::String(s) => Some(s.clone()),
                        serde_json::Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    })
                })
                .collect();

            if join_values.is_empty() && jc.join_type == JoinType::Inner {
                return Ok(encode::encode_empty_query_response());
            }

            let join_fields = joined_field_lists
                .iter()
                .find(|(t, _)| t == &jc.table_name)
                .map(|(_, f)| f.as_str())
                .unwrap_or("_docID");

            let filter_str = if join_values.is_empty() {
                String::new()
            } else {
                let in_values = join_values
                    .iter()
                    .map(|v| format!("\"{}\"", v))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("(filter: {{{}: {{_in: [{}]}}}})", jc.right_col, in_values)
            };

            let joined_graphql = format!(
                "query {{ {}{} {{ {} }} }}",
                jc.table_name, filter_str, join_fields
            );

            debug!(graphql = %joined_graphql, "JOIN: querying joined table");

            let joined_response = self
                .execute_graphql(&joined_graphql, txn_id, caller)
                .await?;

            let joined_docs = joined_response
                .data
                .as_ref()
                .and_then(|d| d.get(&jc.table_name))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            table_docs.insert(jc.table_name.clone(), joined_docs.clone());

            join_results.push((
                jc.table_name.clone(),
                jc.join_type.clone(),
                jc.left_col.clone(),
                jc.right_col.clone(),
                joined_docs,
            ));
        }

        // Walk the fetched rows as nested loops. The old product buffered
        // one row context per match even for a one-row limit.
        let clauses = join_results
            .iter()
            .enumerate()
            .map(
                |(idx, (table, join_type, _left_col, right_col, docs))| JoinRows {
                    table,
                    join_type: join_type.clone(),
                    right_col,
                    left_col: &joins[idx].left_col,
                    left_table: joins[idx].left_table.as_deref().unwrap_or(primary_table),
                    docs,
                },
            )
            .collect();
        let mut walker = JoinWalker::new(primary_table, &primary_docs, clauses);

        let offset_n: usize = _offset.and_then(|o| o.parse().ok()).unwrap_or(0);
        let limit_n: Option<usize> = limit.and_then(|l| l.parse().ok());
        let take = limit_n.unwrap_or(usize::MAX);

        // Preserve the old fetch-order window, including for grouped joins.
        // SQL-correct ORDER BY or GROUP BY would need to run before limiting;
        // stopping at this boundary would otherwise change their results.
        let result_rows = walker.window(offset_n, take, all_select_columns);
        #[cfg(test)]
        self.join_visits
            .store(walker.visited, std::sync::atomic::Ordering::Relaxed);

        if !group_columns.is_empty() && !group_aggregates.is_empty() {
            return encode_grouped_join_rows(&result_rows, group_columns, group_aggregates);
        }

        encode_join_rows(&result_rows)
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
    fn window(
        &mut self,
        skip: usize,
        take: usize,
        all_columns: &[(String, String, String)],
    ) -> Vec<Vec<(String, Option<serde_json::Value>)>> {
        let mut rows = Vec::with_capacity(take.min(64));
        let mut skip = skip;
        while rows.len() < take && self.advance() {
            if skip != 0 {
                skip -= 1;
                continue;
            }
            rows.push(self.project(all_columns));
        }
        rows
    }

    /// The current path as output columns, in table order.
    fn project(
        &self,
        all_columns: &[(String, String, String)],
    ) -> Vec<(String, Option<serde_json::Value>)> {
        let mut columns = project_columns(
            self.primary_table,
            &self.primary[self.primary_pos],
            all_columns,
        );
        for (level, clause) in self.clauses.iter().enumerate() {
            match self.frames[level].chosen {
                Some(row) => columns.extend(project_columns(
                    clause.table,
                    &clause.docs[row],
                    all_columns,
                )),
                None => columns.extend(null_columns_for_table(clause.table, all_columns)),
            }
        }
        columns
    }
}

/// Build the GraphQL field list for a table query.
///
/// Includes selected columns from all_select_columns plus join key columns.
fn build_field_list(
    table: &str,
    all_select_columns: &[(String, String, String)],
    joins: &[JoinClause],
    is_primary: bool,
) -> String {
    let mut fields: RapidHashSet<String> = RapidHashSet::new();

    // Add selected fields for this table
    for (tbl, field, _alias) in all_select_columns {
        if tbl == table && field != "*" {
            fields.insert(field.clone());
        }
    }

    // Add join key columns — include left_col for the table it belongs to
    for jc in joins {
        let left_tbl = jc.left_table.as_deref().unwrap_or("");
        if is_primary && (left_tbl.is_empty() || left_tbl == table) {
            fields.insert(jc.left_col.clone());
        }
        if !is_primary && left_tbl == table {
            fields.insert(jc.left_col.clone());
        }
        if jc.table_name == table {
            fields.insert(jc.right_col.clone());
        }
    }

    if fields.is_empty() {
        "_docID".to_string()
    } else {
        fields.into_iter().collect::<Vec<_>>().join(" ")
    }
}

fn project_columns(
    table: &str,
    doc: &serde_json::Value,
    all_columns: &[(String, String, String)],
) -> Vec<(String, Option<serde_json::Value>)> {
    let mut result = Vec::new();

    for (tbl, field, alias) in all_columns {
        if tbl != table {
            continue;
        }
        if field == "*" {
            if let Some(obj) = doc.as_object() {
                for (k, v) in obj {
                    result.push((k.clone(), Some(v.clone())));
                }
            }
        } else {
            let val = doc.get(field).cloned();
            result.push((alias.clone(), val));
        }
    }

    result
}

fn encode_grouped_join_rows(
    rows: &[Vec<(String, Option<serde_json::Value>)>],
    group_columns: &[String],
    aggregates: &[AggregateExpr],
) -> PgWireResult<Response> {
    // Group rows by the GROUP BY column values
    let mut groups: Vec<(Vec<String>, usize)> = Vec::new();

    for row in rows {
        let key: Vec<String> = group_columns
            .iter()
            .map(|gc| {
                row.iter()
                    .find(|(name, _)| name == gc)
                    .and_then(|(_, val)| val.as_ref())
                    .map(|v| match v {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default()
            })
            .collect();

        if let Some(existing) = groups.iter_mut().find(|(k, _)| k == &key) {
            existing.1 += 1;
        } else {
            groups.push((key, 1));
        }
    }

    // Build field infos: group columns + aggregates
    let mut field_infos = Vec::new();
    for gc in group_columns {
        field_infos.push(FieldInfo::new(
            gc.clone(),
            None,
            None,
            Type::TEXT,
            FieldFormat::Text,
        ));
    }
    for agg in aggregates {
        let pg_type = match agg.func {
            AggFunc::Count => Type::INT8,
            AggFunc::Avg => Type::FLOAT8,
            _ => Type::INT8,
        };
        field_infos.push(FieldInfo::new(
            agg.alias.clone(),
            None,
            None,
            pg_type,
            FieldFormat::Text,
        ));
    }

    let schema = Arc::new(field_infos);
    let mut encoded_rows = Vec::new();

    for (key, count) in &groups {
        let mut encoder = DataRowEncoder::new(schema.clone());

        for val in key {
            encoder.encode_field(&val.as_str())?;
        }

        for agg in aggregates {
            match agg.func {
                AggFunc::Count => encoder.encode_field(&(*count as i64))?,
                _ => encoder.encode_field(&(*count as i64))?,
            }
        }

        encoded_rows.push(Ok(encoder.take_row()));
    }

    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(encoded_rows),
    )))
}

fn null_columns_for_table(
    table: &str,
    all_columns: &[(String, String, String)],
) -> Vec<(String, Option<serde_json::Value>)> {
    all_columns
        .iter()
        .filter(|(t, _, _)| t == table)
        .map(|(_, _, alias)| (alias.clone(), None))
        .collect()
}

fn values_match(a: Option<&serde_json::Value>, b: Option<&serde_json::Value>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            let a_str = value_as_str(a);
            let b_str = value_as_str(b);
            a_str == b_str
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

fn encode_join_rows(rows: &[Vec<(String, Option<serde_json::Value>)>]) -> PgWireResult<Response> {
    if rows.is_empty() {
        return Ok(encode::encode_empty_query_response());
    }

    let field_infos: Vec<FieldInfo> = rows[0]
        .iter()
        .map(|(name, val)| {
            let pg_type = match val {
                Some(serde_json::Value::Number(n)) if n.is_f64() => Type::FLOAT8,
                Some(serde_json::Value::Number(_)) => Type::INT8,
                Some(serde_json::Value::Bool(_)) => Type::BOOL,
                _ => Type::TEXT,
            };
            FieldInfo::new(name.clone(), None, None, pg_type, FieldFormat::Text)
        })
        .collect();

    let schema = Arc::new(field_infos);
    let mut encoded_rows = Vec::with_capacity(rows.len());

    for row in rows {
        let mut encoder = DataRowEncoder::new(schema.clone());
        for (idx, (_name, val)) in row.iter().enumerate() {
            let pg_type = schema[idx].datatype();
            match val {
                None | Some(serde_json::Value::Null) => {
                    encoder.encode_field(&None::<&str>)?;
                }
                Some(serde_json::Value::String(s)) => {
                    encoder.encode_field(&s.as_str())?;
                }
                Some(serde_json::Value::Number(n)) => {
                    if pg_type == &Type::INT8 {
                        encoder.encode_field(&n.as_i64().unwrap_or(0))?;
                    } else if pg_type == &Type::FLOAT8 {
                        encoder.encode_field(&n.as_f64().unwrap_or(0.0))?;
                    } else {
                        encoder.encode_field(&n.to_string().as_str())?;
                    }
                }
                Some(serde_json::Value::Bool(b)) => {
                    encoder.encode_field(b)?;
                }
                Some(other) => {
                    let s = other.to_string();
                    encoder.encode_field(&s.as_str())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn columns() -> Vec<(String, String, String)> {
        vec![
            ("a".to_string(), "id".to_string(), "a_id".to_string()),
            ("b".to_string(), "v".to_string(), "b_v".to_string()),
            ("c".to_string(), "w".to_string(), "c_w".to_string()),
        ]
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

    fn walk(
        walker: &mut JoinWalker<'_>,
        skip: usize,
        take: usize,
    ) -> Vec<Vec<(String, Option<serde_json::Value>)>> {
        walker.window(skip, take, &columns())
    }

    fn values(rows: &[Vec<(String, Option<serde_json::Value>)>]) -> Vec<Vec<Option<String>>> {
        rows.iter()
            .map(|row| {
                row.iter()
                    .map(|(_, value)| value.as_ref().map(value_as_str))
                    .collect()
            })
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
    fn sql_limit_visits_only_the_needed_database_join_paths() {
        use defra_core::RequestContext;
        use futures::TryStreamExt;
        use nuclei::net::{TcpListener, TcpStream};
        use pgwire::messages::data::DataRow;
        use query::{QueryExecutor, QueryRequest, QueryRunner, StaticCollectionProvider};
        use std::sync::atomic::Ordering;

        const SQL: &str = "SELECT JoinA.label AS a, JoinB.label AS b \
                          FROM JoinA INNER JOIN JoinB ON JoinA.bucket = JoinB.bucket";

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
                    "type JoinA { bucket: String label: String }
                     type JoinB { bucket: String label: String }",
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
                .map(|id| format!(r#"{{ bucket: "same", label: "{id}" }}"#))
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

            let all = rows(&handler, &mut client, SQL).await;
            assert_eq!(all.len(), 64);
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
        })
        .unwrap();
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
        assert!(out.iter().all(|row| row[1].1.is_none()));
        let mut inner = JoinWalker::new("a", &primary, simple(&none, JoinType::Inner));
        assert!(walk(&mut inner, 0, usize::MAX).is_empty());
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
            .map(|row| {
                row.iter()
                    .find(|(name, _)| name == "c_w")
                    .and_then(|(_, value)| value.as_ref())
                    .and_then(serde_json::Value::as_str)
            })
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
        while walker.advance() {
            let row = walker.project(&columns());
            let text: Vec<String> = row
                .iter()
                .filter(|(name, _)| name == "b_v" || name == "c_w")
                .filter_map(|(_, value)| value.as_ref().map(value_as_str))
                .collect();
            pairs.push(text.join(":"));
        }
        // Only the `x` match of `b` has rows in `c`, and it has two, in the
        // inner table's order.
        assert_eq!(pairs, vec!["x:p", "x:q"]);
    }
}
