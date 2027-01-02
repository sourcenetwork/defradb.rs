mod bind;
mod grouped;
mod predicate;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod width;

use std::collections::hash_map::Entry;
use std::io;
use std::sync::Arc;

use bytes::{BufMut, Bytes, BytesMut};
use futures::stream;
use identity::auth::Caller;
use pgwire::api::results::{FieldInfo, QueryResponse, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::data::DataRow;
use pgwire::types::ToSqlText;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value;
use sqlparser::ast::Expr;
use tracing::debug;

use crate::bridge::expr::Filter;
use crate::bridge::join::{JoinClause, JoinItem, JoinPlan};
use crate::bridge::JoinType;
use crate::types::field_kind_to_pg_type;

use super::{pg_error, DefraQueryHandler};
use bind::{BoundJoin, GroupedJoin, OnTypes, Projection};
use grouped::{encode_grouped_join_rows, Budget, Key};
use predicate::{key_predicate, KeyPredicate};

/// Receives the joined rows of [`DefraQueryHandler::walk_join`]: one document
/// per relation, null for a left join's miss, and the bytes still unspent.
pub(super) trait JoinSink {
    fn row(&mut self, documents: &[&Value], budget: &mut usize) -> PgWireResult<()>;
}

/// Whether the inputs' own reads can apply this conjunct of WHERE exactly.
pub(super) fn applies_to_input(
    plan: &JoinPlan,
    conjunct: &Expr,
    schemas: &[Arc<CollectionVersion>],
) -> bool {
    predicate::filters(plan, Some(conjunct), schemas).is_ok_and(|filters| {
        filters.iter().any(|slot| !slot.is_empty())
            && filters.iter().zip(schemas).all(|(slot, schema)| {
                let integer = |name: &str| {
                    schema.fields.iter().any(|field| {
                        field.name == name && field_kind_to_pg_type(&field.kind) == Type::INT8
                    })
                };
                slot.iter().all(|filter| filter.compares_exactly(&integer))
            })
    })
}

impl DefraQueryHandler {
    pub(super) async fn join_schemas(
        &self,
        plan: &JoinPlan,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Arc<CollectionVersion>>> {
        let collections = self.statement_collections(txn_id, caller)?;
        let mut schemas = Vec::with_capacity(plan.tables.len());
        for table in &plan.tables {
            let schema = collections
                .get_collection(table)
                .await
                .map_err(|e| PgWireError::ApiError(Box::new(e)))?
                .ok_or_else(|| pg_error("42P01", format!("relation \"{table}\" does not exist")))?;
            schemas.push(schema);
        }
        Ok(schemas)
    }

    async fn bind_join<'plan>(
        &self,
        plan: &'plan mut JoinPlan,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<BoundJoin<'plan>> {
        let schemas = self.join_schemas(plan, txn_id, caller).await?;
        BoundJoin::bind(plan, &schemas)
    }

    pub(super) async fn describe_join(
        &self,
        mut plan: JoinPlan,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        Ok(self
            .bind_join(&mut plan, txn_id, caller)
            .await?
            .projection
            .into_fields())
    }

    pub(super) async fn handle_join(
        &self,
        mut plan: JoinPlan,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let BoundJoin {
            plan,
            on,
            filters,
            projection,
            blobs,
        } = self.bind_join(&mut plan, txn_id, caller).await?;
        if plan.limit == 0 {
            #[cfg(test)]
            self.join_visits
                .store(0, std::sync::atomic::Ordering::Relaxed);
            return Ok(Response::Query(QueryResponse::new(
                Arc::new(projection.into_fields()),
                stream::empty(),
            )));
        }
        let group = match &projection {
            Projection::Grouped(group) => Some(group),
            Projection::Rows(_) => None,
        };
        let (docs, mut budget) = self
            .fetch_join(plan, &on, filters, group, txn_id, caller)
            .await?;
        let mut walker = JoinWalker::bound(plan, &docs, on, &mut budget).await?;
        let response = match projection {
            Projection::Grouped(group) => {
                encode_grouped_join_rows(group, &mut walker, budget).await
            }
            Projection::Rows(fields) => encode_join_rows(&mut walker, fields, budget).await,
        };
        #[cfg(test)]
        self.join_visits
            .store(walker.visited, std::sync::atomic::Ordering::Relaxed);
        response
    }

    /// Read every input of the join, each narrowed by its own predicates and
    /// by the keys already read. Returns what is left of the budget.
    async fn fetch_join(
        &self,
        plan: &JoinPlan,
        on: &[OnTypes],
        filters: Vec<Vec<Filter<'_>>>,
        group: Option<&GroupedJoin<'_>>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<(Vec<Vec<Value>>, Budget)> {
        let mut budget = Budget(self.join_memory_bytes);
        let mut docs: Vec<Vec<Value>> = Vec::with_capacity(plan.tables.len());
        let mut slice = WorkSlice::default();
        for (idx, (table, mut predicates)) in plan.tables.iter().zip(filters).enumerate() {
            // Temporary predicates only overlap request construction. The
            // request itself stays live while the engine collects rows.
            let response = {
                let mut scratch = Budget(budget.0);
                if idx != 0 {
                    let join = &plan.joins[idx - 1];
                    let keys = if docs[0].is_empty() {
                        KeyPredicate::Empty
                    } else {
                        key_predicate(
                            join,
                            &on[idx - 1],
                            &docs[join.left.slot()],
                            &budget,
                            &mut slice,
                        )
                        .await?
                    };
                    match keys {
                        KeyPredicate::Empty if predicates.is_empty() => {
                            if join.join_type == JoinType::Inner {
                                docs.clear();
                                budget = Budget(self.join_memory_bytes);
                            }
                            docs.push(Vec::new());
                            continue;
                        }
                        KeyPredicate::Empty => {
                            // Let the backend validate predicates even when
                            // this input cannot contribute any rows.
                            predicates.push(Filter::Compare(
                                &join.right.field,
                                "_in",
                                Box::new(Filter::List(Vec::new())),
                            ));
                        }
                        KeyPredicate::In(predicate) => {
                            scratch.debit(predicate.capacity())?;
                            predicates.push(Filter::Raw(predicate.into()));
                        }
                        KeyPredicate::Scan => {}
                    }
                }
                let fields = build_field_list(plan, idx, group, &blobs[idx]);
                scratch.debit(fields.capacity())?;
                let graphql = join_request(table, &predicates, &fields, scratch)?;
                drop(fields);
                drop(predicates);
                let result_bytes = budget.0.saturating_sub(graphql.capacity());
                debug!(%graphql, "JOIN: querying table");
                #[cfg(test)]
                self.join_reads
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut request = Self::session_request(query::QueryRequest::new(graphql), caller);
                request.context = request.context.with_result_memory_bytes(result_bytes);
                Self::execute_request_on(self.executor.as_ref(), request, txn_id).await?
            };
            if response.has_errors() {
                if response
                    .errors
                    .iter()
                    .any(|error| error.code() == Some(query::limits::RESULT_MEMORY_EXCEEDED))
                {
                    return Err(Budget::exceeded());
                }
                let message = super::format_errors(&response.errors);
                return Err(pg_error("XX000", format!("JOIN input {table}: {message}")));
            }
            let mut rows = match response
                .data
                .and_then(|mut data| data.get_mut(table).map(Value::take))
            {
                Some(Value::Array(rows)) => rows,
                _ => vec![],
            };
            // No path survives a missing required input. Still run the
            // aggregate encoder, which emits one row for an ungrouped count.
            if rows.is_empty() && (idx == 0 || plan.joins[idx - 1].join_type == JoinType::Inner) {
                docs.clear();
                docs.push(Vec::new());
                budget = Budget(self.join_memory_bytes);
                continue;
            }
            crate::blob::rows_to_bytea(&mut rows, &blobs[idx]);
            // Charge the final post-processed rows to subsequent join phases.
            budget.debit(rows.capacity() * size_of::<Value>())?;
            for row in &rows {
                slice.step().await;
                budget.document(row)?;
            }
            docs.push(rows);
        }
        Ok((docs, budget))
    }

    /// Give every joined row to `sink`, which charges what it keeps to the
    /// budget the inputs left.
    pub(super) async fn walk_join<S>(
        &self,
        mut plan: JoinPlan,
        schemas: &[Arc<CollectionVersion>],
        txn_id: Option<&str>,
        caller: Option<&Caller>,
        sink: &mut S,
    ) -> PgWireResult<usize>
    where
        S: JoinSink,
    {
        let BoundJoin {
            plan, on, filters, ..
        } = BoundJoin::bind(&mut plan, schemas)?;
        let (docs, mut budget) = self
            .fetch_join(plan, &on, filters, None, txn_id, caller)
            .await?;
        let mut walker = JoinWalker::bound(plan, &docs, on, &mut budget).await?;
        while walker.advance().await? {
            sink.row(&walker.row, &mut budget.0)?;
        }
        #[cfg(test)]
        self.join_visits
            .store(walker.visited, std::sync::atomic::Ordering::Relaxed);
        Ok(budget.0)
    }

    /// Check a join as executing it would, without reading its inputs.
    pub(super) fn check_join(
        mut plan: JoinPlan,
        schemas: &[Arc<CollectionVersion>],
    ) -> PgWireResult<()> {
        BoundJoin::bind(&mut plan, schemas).map(drop)
    }
}

// Measure escaped literals with the same writer that emits the request.
impl io::Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.debit(bytes.len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Charge the whole request before allocating its only text buffer.
fn join_request(
    table: &str,
    filters: &[Filter<'_>],
    fields: &str,
    mut scratch: Budget,
) -> PgWireResult<String> {
    let available = scratch.0;
    write_request(&mut scratch, table, filters, fields).map_err(|_| Budget::exceeded())?;
    let mut request = Vec::with_capacity(available - scratch.0);
    write_request(&mut request, table, filters, fields).expect("writing to a Vec cannot fail");
    Ok(String::from_utf8(request).expect("GraphQL is UTF-8"))
}

fn write_request(
    out: &mut impl io::Write,
    table: &str,
    filters: &[Filter<'_>],
    fields: &str,
) -> io::Result<()> {
    let (prefix, suffix) = match filters.len() {
        0 => ("", ""),
        1 => ("(filter: {", "})"),
        _ => ("(filter: {_and: [{", "}]})"),
    };
    write!(out, "query {{ {table}{prefix}")?;
    for (i, filter) in filters.iter().enumerate() {
        if i != 0 {
            out.write_all(b"}, {")?;
        }
        filter.write(out)?;
    }
    write!(out, "{suffix} {{ {fields} }} }}")
}

fn build_field_list(
    plan: &JoinPlan,
    table: usize,
    group: Option<&GroupedJoin<'_>>,
    blobs: &[String],
) -> String {
    let mut fields = RapidHashSet::new();
    if let Some(group) = group {
        fields.extend(group.inputs(table));
    } else {
        for item in &plan.projection {
            if let JoinItem::Column { source, .. } = item {
                if source.slot() == table {
                    fields.insert(source.field.as_str());
                }
            }
        }
    }
    for (idx, join) in plan.joins.iter().enumerate() {
        if join.left.slot() == table {
            fields.insert(&join.left.field);
        }
        if idx + 1 == table {
            fields.insert(&join.right.field);
        }
    }
    fields
        .into_iter()
        .map(|name| crate::blob::selection(name, blobs.iter().any(|b| b == name)).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default)]
pub(super) struct WorkSlice(usize);

impl WorkSlice {
    pub(super) async fn step(&mut self) {
        if self.0 == 256 {
            self.0 = 0;
            nuclei::task::yield_now().await;
        }
        self.0 += 1;
    }
}

/// The next sibling, if any, of the row on the current path.
#[derive(Clone, Copy, Default)]
struct Frame {
    next: Option<usize>,
}

struct WalkOn<'docs> {
    types: OnTypes,
    first: RapidHashMap<Key<'docs>, usize>,
    next: Vec<usize>,
}

impl<'docs> WalkOn<'docs> {
    async fn build(
        types: OnTypes,
        field: &str,
        rows: &'docs [Value],
        budget: &mut Budget,
        slice: &mut WorkSlice,
    ) -> PgWireResult<Self> {
        budget.debit(rows.len() * size_of::<usize>())?;
        let mut first = RapidHashMap::new();
        let mut next = vec![rows.len(); rows.len()];
        // Prepending in reverse fetch order preserves duplicates and their
        // order without allocating a separate vector for every distinct key.
        for (index, doc) in rows.iter().enumerate().rev() {
            slice.step().await;
            let Some(value) = doc.get(field).filter(|v| !v.is_null()) else {
                continue;
            };
            let key = Key::on(&types.right, &types.left, value)?;
            match first.entry(key) {
                Entry::Occupied(mut entry) => next[index] = entry.insert(index),
                Entry::Vacant(entry) => {
                    budget.debit(4 * (size_of::<(Key, usize)>() + 1))?;
                    entry.insert(index);
                }
            }
        }
        Ok(Self { types, first, next })
    }
}

/// Walk the matching chains in fetch order. The current path holds one borrowed
/// document per SQL relation slot, even when several slots name one collection.
struct JoinWalker<'docs> {
    plan: &'docs JoinPlan,
    docs: &'docs [Vec<Value>],
    on: Vec<WalkOn<'docs>>,
    frames: Vec<Frame>,
    row: Vec<&'docs Value>,
    primary_pos: usize,
    depth: usize,
    started: bool,
    slice: WorkSlice,
    /// Complete paths reached, including those skipped by OFFSET.
    #[cfg(test)]
    visited: usize,
}

type Projected<'docs> = (&'docs str, Option<&'docs Value>);

trait VisitJoinedRow<'docs>: FnMut(&JoinWalker<'docs>) -> PgWireResult<()> {}

impl<'docs, F> VisitJoinedRow<'docs> for F where F: FnMut(&JoinWalker<'docs>) -> PgWireResult<()> {}

impl<'docs> JoinWalker<'docs> {
    #[cfg(test)]
    fn new(plan: &'docs JoinPlan, docs: &'docs [Vec<Value>]) -> Self {
        use futures::FutureExt;
        Self::untyped(plan, docs).now_or_never().unwrap()
    }

    #[cfg(test)]
    async fn untyped(plan: &'docs JoinPlan, docs: &'docs [Vec<Value>]) -> Self {
        let on = plan
            .joins
            .iter()
            .map(|_| OnTypes {
                left: Type::UNKNOWN,
                right: Type::UNKNOWN,
            })
            .collect();
        let mut budget = Budget::DEFAULT;
        Self::bound(plan, docs, on, &mut budget).await.unwrap()
    }

    async fn bound(
        plan: &'docs JoinPlan,
        docs: &'docs [Vec<Value>],
        types: Vec<OnTypes>,
        budget: &mut Budget,
    ) -> PgWireResult<Self> {
        let mut slice = WorkSlice::default();
        let mut on = Vec::with_capacity(types.len());
        for ((clause, types), rows) in plan.joins.iter().zip(types).zip(&docs[1..]) {
            on.push(WalkOn::build(types, &clause.right.field, rows, budget, &mut slice).await?);
        }
        Ok(Self {
            plan,
            docs,
            on,
            frames: vec![Frame::default(); plan.joins.len()],
            row: vec![&Value::Null; docs.len()],
            primary_pos: 0,
            depth: 0,
            started: false,
            slice,
            #[cfg(test)]
            visited: 0,
        })
    }

    async fn advance(&mut self) -> PgWireResult<bool> {
        if self.started {
            self.backtrack();
        } else {
            self.started = true;
        }
        while self.primary_pos < self.docs[0].len() {
            self.slice.step().await;
            if self.depth == 0 {
                self.row[0] = &self.docs[0][self.primary_pos];
            }
            if self.depth == self.frames.len() {
                #[cfg(test)]
                {
                    self.visited += 1;
                }
                return Ok(true);
            }
            if self.descend(self.depth)? {
                self.depth += 1;
            } else {
                self.backtrack();
            }
        }
        Ok(false)
    }

    fn descend(&mut self, level: usize) -> PgWireResult<bool> {
        let clause = &self.plan.joins[level];
        let docs = &self.docs[level + 1];
        let frame = &mut self.frames[level];
        let on = &self.on[level];
        let index = match frame.next.take() {
            Some(next) => Some(next),
            None => self.row[clause.left.slot()]
                .get(&clause.left.field)
                .filter(|value| !value.is_null())
                .map(|value| Key::on(&on.types.left, &on.types.right, value))
                .transpose()?
                .and_then(|key| on.first.get(&key).copied()),
        };
        if let Some(index) = index {
            self.row[level + 1] = &docs[index];
            let next = on.next[index];
            frame.next = (next < docs.len()).then_some(next);
            return Ok(true);
        }
        if clause.join_type == JoinType::Left {
            self.row[level + 1] = &Value::Null;
            return Ok(true);
        }
        Ok(false)
    }

    fn backtrack(&mut self) {
        while self.depth > 0 {
            self.depth -= 1;
            // A LEFT miss has no sibling. An exhausted chain is already
            // clear for the next prefix and must not emit a synthetic miss.
            if self.frames[self.depth].next.is_some() {
                return;
            }
        }
        self.primary_pos += 1;
    }

    fn projected(&self) -> impl Iterator<Item = Projected<'docs>> + '_ {
        self.plan.projection.iter().map(|item| {
            let JoinItem::Column { source, alias } = item else {
                unreachable!("ordinary join projections contain only bound columns")
            };
            let doc = self.row[source.slot()];
            (alias.as_str(), doc.get(&source.field))
        })
    }

    /// Ordinary queries stop before searching for another path. Grouped
    /// queries instead consume `advance` to exhaustion and page the groups.
    async fn window<F>(
        &mut self,
        mut skip: usize,
        mut take: usize,
        mut visit: F,
    ) -> PgWireResult<()>
    where
        F: VisitJoinedRow<'docs>,
    {
        while take != 0 && self.advance().await? {
            if skip != 0 {
                skip -= 1;
                continue;
            }
            visit(self)?;
            take -= 1;
        }
        Ok(())
    }
}

type BudgetError = fn() -> PgWireError;

// DataRowEncoder grows a private buffer before exposing the encoded size.
// JOIN fields are text-format, including arrays (JSONB). Write their length
// prefixes and payloads here so even a single field cannot outrun the budget.
pub(super) struct JoinRowEncoder {
    budget: Budget,
    exceeded: BudgetError,
    data: Vec<u8>,
    scalar: BytesMut,
}

impl JoinRowEncoder {
    fn new(budget: Budget) -> Self {
        Self::reporting(budget.0, Budget::exceeded)
    }

    /// An encoder that may use `bytes` and reports `exceeded` beyond them.
    pub(super) fn reporting(bytes: usize, exceeded: BudgetError) -> Self {
        Self {
            budget: Budget(bytes),
            exceeded,
            data: Vec::new(),
            scalar: BytesMut::new(),
        }
    }

    fn debit(&mut self, bytes: usize) -> PgWireResult<()> {
        self.budget.debit(bytes).map_err(|_| (self.exceeded)())
    }

    /// Pays for the slot a finished row takes in the answer.
    pub(super) fn reserve_row(&mut self) -> PgWireResult<()> {
        self.debit(2 * size_of::<PgWireResult<DataRow>>())
    }

    fn reserve(&mut self, bytes: usize) -> PgWireResult<()> {
        self.debit(bytes)?;
        let required = self.data.len() + bytes;
        let capacity = self.data.capacity();
        if required > capacity {
            // Grow geometrically only while the spare space fits. Return
            // unused capacity before retaining the row.
            let spare = (capacity * 2).max(16).saturating_sub(required);
            self.data.reserve_exact(bytes + spare.min(self.budget.0));
        }
        Ok(())
    }

    pub(super) fn text(&mut self, value: Option<&str>) -> PgWireResult<()> {
        self.reserve(4 + value.map_or(0, str::len))?;
        self.data.put_i32(value.map_or(-1, |s| s.len() as i32));
        if let Some(s) = value {
            self.data.extend_from_slice(s.as_bytes());
        }
        Ok(())
    }

    // Only fixed-size inputs use scratch space. In particular, keep pgwire's
    // exact float formatting without guessing its length.
    fn scalar(&mut self, value: impl ToSqlText, field: &FieldInfo) -> PgWireResult<()> {
        self.scalar.clear();
        value.to_sql_text(field.datatype(), &mut self.scalar, field.format_options())?;
        self.reserve(4 + self.scalar.len())?;
        self.data.put_i32(self.scalar.len() as i32);
        self.data.extend_from_slice(&self.scalar);
        Ok(())
    }

    pub(super) fn value(&mut self, value: Option<&Value>, field: &FieldInfo) -> PgWireResult<()> {
        match value {
            None | Some(Value::Null) => self.text(None),
            Some(Value::String(s)) if *field.datatype() != Type::JSONB => self.text(Some(s)),
            Some(Value::Bool(b)) if *field.datatype() != Type::JSONB => self.scalar(b, field),
            Some(Value::Number(n)) if *field.datatype() == Type::INT8 => {
                self.scalar(n.as_i64().unwrap_or(0), field)
            }
            Some(Value::Number(n)) if *field.datatype() == Type::FLOAT4 => {
                self.scalar(n.as_f64().unwrap_or(0.0) as f32, field)
            }
            Some(Value::Number(n)) if *field.datatype() == Type::FLOAT8 => {
                self.scalar(n.as_f64().unwrap_or(0.0), field)
            }
            Some(json) => {
                // Charge escaped JSON as it is written, without first building
                // a potentially much larger temporary string.
                let pos = self.data.len();
                self.reserve(4)?;
                self.data.put_i32(0);
                serde_json::to_writer(&mut *self, json).map_err(|err| {
                    if err.io_error_kind() == Some(io::ErrorKind::OutOfMemory) {
                        (self.exceeded)()
                    } else {
                        PgWireError::ApiError(Box::new(err))
                    }
                })?;
                let len = self.data.len() - pos - 4;
                self.data[pos..pos + 4].copy_from_slice(&(len as i32).to_be_bytes());
                Ok(())
            }
        }
    }

    pub(super) fn take_row(&mut self, width: usize) -> DataRow {
        let mut data = std::mem::take(&mut self.data);
        data.shrink_to_fit();
        DataRow::new(Bytes::from(data).into(), width as i16)
    }
}

impl io::Write for JoinRowEncoder {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.reserve(bytes.len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        self.data.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn encode_join_rows(
    walker: &mut JoinWalker<'_>,
    fields: Vec<FieldInfo>,
    budget: Budget,
) -> PgWireResult<Response> {
    let schema = Arc::new(fields);
    let mut encoder = JoinRowEncoder::new(budget);
    let mut encoded = Vec::new();
    walker
        .window(walker.plan.offset, walker.plan.limit, |row| {
            encoder.reserve_row()?;
            for ((_, value), field) in row.projected().zip(schema.iter()) {
                encoder.value(value, field)?;
            }
            encoded.push(Ok(encoder.take_row(schema.len())));
            Ok(())
        })
        .await?;
    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(encoded),
    )))
}

#[cfg(test)]
mod walk_tests {
    use super::tests::plan;
    use super::*;
    use crate::wire::Connection;
    use futures::{FutureExt, TryStreamExt};
    use nuclei::net::{TcpListener, TcpStream};
    use serde_json::json;

    const INNER: &str = "SELECT a.id AS a_id, b.v AS b_v FROM a JOIN b ON a.id = b.pid";
    const LEFT: &str = "SELECT a.id AS a_id, b.v AS b_v FROM a LEFT JOIN b ON a.id = b.pid";

    fn primary() -> Vec<Value> {
        vec![json!({"id": 1}), json!({"id": 2})]
    }

    fn docs() -> Vec<Value> {
        vec![
            json!({"pid": 1, "v": "x"}),
            json!({"pid": 1, "v": "y"}),
            json!({"pid": 2, "v": "z"}),
        ]
    }

    fn walk<'docs>(
        walker: &mut JoinWalker<'docs>,
        skip: usize,
        take: usize,
    ) -> Vec<Vec<Projected<'docs>>> {
        let mut rows = Vec::new();
        walker
            .window(skip, take, |row| {
                rows.push(row.projected().collect());
                Ok(())
            })
            .now_or_never()
            .unwrap()
            .unwrap();
        rows
    }

    #[test]
    fn join_row_charges_repeated_text_and_escaped_arrays_exactly_once() {
        let mut plan = plan(
            "SELECT a.name, a.name, e.rate, e.tags FROM Accounts a JOIN Entries e ON a.id = e.owner",
        );
        let bound = BoundJoin::bind(&mut plan, &tests::collections()).unwrap();
        let Projection::Rows(fields) = bound.projection else {
            panic!("expected ordinary rows");
        };
        let name = "é".repeat(256);
        let tags = json!([{"x": "\u{1}".repeat(128)}, null, "a\"b"]);
        let docs = [
            vec![json!({"id": 1, "name": name})],
            vec![json!({"owner": 1, "tags": tags})],
        ];
        let tags = tags.to_string();
        let bytes = 2 * size_of::<PgWireResult<DataRow>>() + 4 * 4 + name.len() * 2 + tags.len();
        let run = |budget| {
            encode_join_rows(
                &mut JoinWalker::new(bound.plan, &docs),
                fields.clone(),
                Budget(budget),
            )
            .now_or_never()
            .unwrap()
        };
        let rows = tests::decode(
            run(bytes).unwrap(),
            &[
                ("name", Type::TEXT),
                ("name", Type::TEXT),
                ("rate", Type::FLOAT8),
                ("tags", Type::JSONB),
            ],
        );
        assert_eq!(rows, [[Some(name.clone()), Some(name), None, Some(tags)]]);
        assert!(
            matches!(run(bytes - 1), Err(PgWireError::UserError(info)) if info.code == "54000")
        );
    }

    #[test]
    fn grouped_json_strings_charge_escaped_bytes_and_preserve_sql_null() {
        let plan = plan(
            "SELECT e.tags FROM Accounts a LEFT JOIN Entries e ON a.id = e.owner GROUP BY e.tags",
        );
        let escaped = "\u{1}".repeat(1024);
        let docs = [
            vec![json!({"id": 1}), json!({"id": 2})],
            vec![json!({"owner": 1, "tags": escaped})],
        ];
        let run = |budget| {
            let group = GroupedJoin::bind(&plan, &tests::collections()).unwrap();
            encode_grouped_join_rows(group, &mut JoinWalker::new(&plan, &docs), budget)
                .now_or_never()
                .unwrap()
        };
        assert_eq!(
            tests::decode(run(Budget::DEFAULT).unwrap(), &[("tags", Type::JSONB)]),
            [[Some(json!(escaped).to_string())], [None]]
        );
        assert!(
            matches!(run(Budget(4096)), Err(PgWireError::UserError(info)) if info.code == "54000")
        );
    }

    #[test]
    fn grouped_join_stops_at_oversized_field_before_finishing_later_aggregates() {
        let plan = plan(
            "SELECT a.name, MIN(a.name), SUM(e.amount) FROM Accounts a \
             JOIN Entries e ON a.id = e.owner GROUP BY a.name",
        );
        let group = GroupedJoin::bind(&plan, &tests::collections()).unwrap();
        let docs = [
            vec![json!({"id": 1, "name": "x".repeat(2304)})],
            vec![
                json!({"owner": 1, "amount": i64::MAX}),
                json!({"owner": 1, "amount": 1}),
            ],
        ];
        let mut walker = JoinWalker::new(&plan, &docs);
        let result = encode_grouped_join_rows(group, &mut walker, Budget(4096))
            .now_or_never()
            .unwrap();
        // The later SUM would overflow if the whole row were encoded first.
        assert!(matches!(result, Err(PgWireError::UserError(info)) if info.code == "54000"));
    }

    #[test]
    fn timestamp_on_uses_instants_for_the_fetch_and_index() {
        let mut plan = plan(
            "SELECT l.owner AS l, r.owner AS r FROM Entries l LEFT JOIN Entries r ON r.at = l.at",
        );
        let [_, entries] = tests::collections();
        let bound = BoundJoin::bind(&mut plan, &[entries.clone(), entries]).unwrap();
        let docs = [
            vec![
                json!({"owner":1, "at":"2020-01-01T01:00:00+01:00"}),
                json!({"owner":2, "at":"2020-01-01T00:00:00Z"}),
                json!({"owner":3, "at":null}),
            ],
            vec![
                json!({"owner":4, "at":"2019-12-31T19:00:00-05:00"}),
                json!({"owner":5, "at":"2020-01-01T00:00:00.001Z"}),
                json!({"owner":6, "at":"2020-01-01T00:00:00Z"}),
                json!({"owner":7, "at":null}),
            ],
        ];
        let mut budget = Budget::DEFAULT;
        let predicate = key_predicate(
            &bound.plan.joins[0],
            &bound.on[0],
            &docs[0],
            &budget,
            &mut WorkSlice::default(),
        )
        .now_or_never()
        .unwrap()
        .unwrap();
        assert!(
            matches!(predicate, KeyPredicate::In(p) if p == r#"at: {_in: ["2020-01-01T00:00:00Z"]}"#)
        );
        let mut walker = JoinWalker::bound(bound.plan, &docs, bound.on, &mut budget)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(
            walk(&mut walker, 0, usize::MAX),
            [
                [("l", Some(&json!(1))), ("r", Some(&json!(4)))],
                [("l", Some(&json!(1))), ("r", Some(&json!(6)))],
                [("l", Some(&json!(2))), ("r", Some(&json!(4)))],
                [("l", Some(&json!(2))), ("r", Some(&json!(6)))],
                [("l", Some(&json!(3))), ("r", None)],
            ]
        );
    }

    #[test]
    fn float_on_matches_integer_spellings_without_rounding_bigint_joins() {
        let docs = [
            vec![
                json!({"owner":9007199254740992_i64,"rate":1}),
                json!({"owner":2,"rate":-0.0}),
            ],
            vec![
                json!({"owner":9007199254740993_i64,"rate":1.0}),
                json!({"owner":3,"rate":0}),
            ],
        ];
        let [_, entries] = tests::collections();
        let schemas = [entries.clone(), entries];
        let mut float =
            plan("SELECT l.owner, r.owner FROM Entries l JOIN Entries r ON l.rate = r.rate");
        let bound = BoundJoin::bind(&mut float, &schemas).unwrap();
        let mut budget = Budget::DEFAULT;
        let mut walker = JoinWalker::bound(bound.plan, &docs, bound.on, &mut budget)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(
            walk(&mut walker, 0, usize::MAX),
            [
                [
                    ("owner", Some(&json!(9007199254740992_i64))),
                    ("owner", Some(&json!(9007199254740993_i64)))
                ],
                [("owner", Some(&json!(2))), ("owner", Some(&json!(3)))],
            ]
        );
        let mut int =
            plan("SELECT l.owner, r.owner FROM Entries l JOIN Entries r ON l.owner = r.owner");
        let bound = BoundJoin::bind(&mut int, &schemas).unwrap();
        let mut walker = JoinWalker::bound(bound.plan, &docs, bound.on, &mut budget)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert!(walk(&mut walker, 0, usize::MAX).is_empty());
    }

    #[test]
    fn mixed_numeric_on_keeps_every_bigint_that_promotes_to_the_float() {
        let mut plan = plan("SELECT r.owner FROM Entries l JOIN Entries r ON r.owner = l.rate");
        let [_, entries] = tests::collections();
        let bound = BoundJoin::bind(&mut plan, &[entries.clone(), entries]).unwrap();
        let docs = [
            vec![json!({"rate": 9007199254740992.0})],
            vec![
                json!({"owner": 9007199254740992_i64}),
                json!({"owner": 9007199254740993_i64}),
                json!({"owner": 9007199254740994_i64}),
            ],
        ];
        let mut budget = Budget::DEFAULT;
        let predicate = key_predicate(
            &bound.plan.joins[0],
            &bound.on[0],
            &docs[0],
            &budget,
            &mut WorkSlice::default(),
        )
        .now_or_never()
        .unwrap()
        .unwrap();
        assert!(matches!(predicate, KeyPredicate::Scan));
        let mut walker = JoinWalker::bound(bound.plan, &docs, bound.on, &mut budget)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(
            walk(&mut walker, 0, usize::MAX),
            [
                [("owner", Some(&json!(9007199254740992_i64)))],
                [("owner", Some(&json!(9007199254740993_i64)))],
            ]
        );
    }

    #[test]
    fn the_walk_matches_the_materialized_product() {
        let plan = plan(INNER);
        let docs = [primary(), docs()];
        let mut walker = JoinWalker::new(&plan, &docs);
        let rows = walk(&mut walker, 0, usize::MAX);
        assert_eq!(
            rows,
            [
                [("a_id", Some(&json!(1))), ("b_v", Some(&json!("x")))],
                [("a_id", Some(&json!(1))), ("b_v", Some(&json!("y")))],
                [("a_id", Some(&json!(2))), ("b_v", Some(&json!("z")))],
            ]
        );
    }

    #[test]
    fn a_left_join_emits_an_unmatched_row_with_null_columns() {
        let docs = [primary(), vec![json!({"pid": 1, "v": "x"})]];
        let left_plan = plan(LEFT);
        let mut left = JoinWalker::new(&left_plan, &docs);
        assert_eq!(
            walk(&mut left, 0, usize::MAX),
            [
                [("a_id", Some(&json!(1))), ("b_v", Some(&json!("x")))],
                [("a_id", Some(&json!(2))), ("b_v", None)],
            ]
        );
        let inner_plan = plan(INNER);
        let mut inner = JoinWalker::new(&inner_plan, &docs);
        assert_eq!(walk(&mut inner, 0, usize::MAX).len(), 1);
    }

    #[test]
    fn a_limit_stops_the_walk_after_its_rows() {
        let pool = || (0..64).map(|id| json!({"id": id, "v": "x"})).collect();
        let docs = [pool(), pool()];
        let plan = plan("SELECT a.id, b.v FROM a JOIN b ON a.v = b.v");
        let mut walker = JoinWalker::new(&plan, &docs);
        assert_eq!(walk(&mut walker, 0, 1).len(), 1);
        assert_eq!(
            walker.visited, 1,
            "only the first of 4,096 matching paths is visited"
        );

        let mut none = JoinWalker::new(&plan, &docs);
        assert!(walk(&mut none, 0, 0).is_empty());
        assert!(!none.started, "LIMIT 0 never starts the walk");
        assert_eq!(none.visited, 0, "LIMIT 0 visits nothing");
    }

    async fn rows(
        handler: &DefraQueryHandler,
        client: &mut Connection<()>,
        sql: &str,
    ) -> Vec<DataRow> {
        let Response::Query(mut response) = handler.execute_sql(client, sql).await.unwrap() else {
            panic!("expected rows from {sql}");
        };
        response.data_rows().try_collect().await.unwrap()
    }

    async fn fixture(
        schema: &str,
        inputs: &[(&str, &str)],
    ) -> (DefraQueryHandler, Connection<()>, TcpStream) {
        use defra_core::RequestContext;
        use query::{QueryExecutor, QueryRequest, QueryRunner, StaticCollectionProvider};

        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let database = Arc::new(db::DB::open_from_arc(store).await.unwrap());
        let versions = database
            .add_collection(&RequestContext::ambient(), schema)
            .await
            .unwrap();
        let runner = Arc::new(
            QueryRunner::new(
                db::AutoCommitFetcher::new(database.clone()),
                versions.clone(),
            )
            .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
                database,
            ))),
        );
        for (table, input) in inputs {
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
        let remote = TcpStream::connect(listener.get_ref().local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        (handler, Connection::new(socket, peer), remote)
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.joins")]
    fn describe_and_execute_reject_the_same_unsupported_joins() {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let (handler, mut client, _remote) = fixture(
                "type Labels { bucket: String ordinal: Int } type Flags { bucket: String note: String }",
                &[],
            )
            .await;
            let from = "FROM Labels a LEFT JOIN Flags b ON a.bucket = b.bucket";
            for (query, code) in [
                (
                    format!("SELECT a.bucket {from} WHERE b.note IS NULL"),
                    "42601",
                ),
                (
                    format!("SELECT a.bucket {from} WHERE NOT (b.note IS NOT NULL)"),
                    "42601",
                ),
                (
                    format!("SELECT a.bucket {from} WHERE a.bucket = $1 OR b.note = $1"),
                    "42601",
                ),
                (format!("SELECT a.bucket {from} FETCH FIRST 1 ROW ONLY"), "42601"),
                (format!("SELECT a.bucket {from} WHERE a.ordinal LIKE $1 LIMIT 0"), "42883"),
                (format!("SELECT a.bucket {from} WHERE NOT (b.note IS NOT NULL AND b.bucket = $1)"), "42601"),
                (format!("SELECT a.bucket {from} GROUP BY b.note"), "42803"),
                (format!("SELECT a.bucket {from}, Labels c"), "42601"),
                ("SELECT a.bucket FROM Labels c, Labels a JOIN Flags b ON a.bucket = b.bucket".into(), "42601"),
                ("SELECT a.bucket FROM Labels a LEFT JOIN Flags b ON a.ordinal = b.bucket WHERE b.note IS NULL".into(), "42601"),
                (format!("SELECT absent.b.note {from}"), "42P01"),
                (format!("SELECT absent.b.* {from}"), "42P01"),
                (format!("SELECT a.bucket {from} WHERE absent.b.note = 'n'"), "42P01"),
                ("SELECT a.bucket FROM Labels a JOIN Flags b ON absent.a.bucket = b.bucket".into(), "42P01"),
                (format!("SELECT a.bucket {from} WHERE b.note IN (SELECT title FROM Books)"), "42601"),
                (format!("SELECT a.bucket {from} WHERE b.note = ARRAY(SELECT title FROM Books)"), "42601"),
                (format!("SELECT a.bucket {from} WHERE b.nosuch = ARRAY(SELECT title FROM Books)"), "42703"),
                (format!("SELECT a.bucket {from} WHERE b.nosuch IN (SELECT title FROM Books)"), "42703"),
                (format!("SELECT a.bucket {from} WHERE b.note = b.bucket"), "42601"),
                (format!("(SELECT a.bucket {from}) LIMIT -1"), "42601"),
                (format!("(SELECT a.bucket {from}) OFFSET -1"), "42601"),
                (format!("SELECT a.bucket {from} WHERE b.note = ARRAY(SELECT bucket FROM Books)"), "42601"),
                (format!("(SELECT a.bucket {from}) ORDER BY bucket"), "42601"),
                (format!("(SELECT a.bucket {from} ORDER BY a.bucket DESC) LIMIT 1"), "42601"),
                (format!("(SELECT a.bucket {from} FETCH FIRST 1 ROW ONLY) LIMIT 1"), "42601"),
                (format!("((SELECT a.bucket {from}) ORDER BY bucket) LIMIT 1"), "42601"),
                (format!("((SELECT a.bucket {from} FETCH FIRST 1 ROW ONLY)) LIMIT 1"), "42601"),
                (format!("(SELECT a.bucket {from} WHERE b.note = 'n') ORDER BY 1"), "42601"),
                (format!("(SELECT a.bucket {from} WHERE b.nosuch = 'n') ORDER BY bucket"), "42601"),
                ("(SELECT a.bucket FROM absent.Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.note = 'n') ORDER BY bucket".into(), "42601"),
                (format!("(SELECT DISTINCT a.bucket {from}) ORDER BY 1"), "42601"),
                (format!("SELECT DISTINCT a.bucket {from}"), "42601"),
                (
                    format!(
                        "SELECT a.bucket {}",
                        from.replace("Labels", "absent.Labels")
                    ),
                    "42P01",
                ),
                (
                    format!(
                        "SELECT a.bucket {}",
                        from.replace("Flags", r#""PUBLIC".Flags"#)
                    ),
                    "42P01",
                ),
            ] {
                let Err(PgWireError::UserError(description)) =
                    handler.build_field_infos_for_describe(&client, &query).await
                else {
                    panic!("Describe accepted {query}");
                };
                let bound = crate::bridge::substitute_params(&query, &[Some("x".into())]);
                let Err(PgWireError::UserError(execution)) =
                    handler.execute_sql(&mut client, &bound).await
                else {
                    panic!("Execute accepted {bound}");
                };
                assert_eq!(description.code, code, "{query}");
                assert_eq!(execution.code, code, "{query}");
                assert_eq!(description.message, execution.message, "{query}");
                if code == "42703" && query.contains("b.nosuch") {
                    assert_eq!(description.message, r#"column "b.nosuch" does not exist"#);
                }
            }
            let valid = format!("SELECT a.bucket {from} WHERE b.note IS NULL AND b.bucket = $1");
            assert_eq!(
                handler
                    .build_field_infos_for_describe(&client, &valid)
                    .await
                    .unwrap()
                    .len(),
                1
            );
        })
        .unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.parameters")]
    fn typed_predicates_reach_their_collection() {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let (handler, mut client, _remote) = fixture(
                "type Labels { bucket: String active: String label: String }
                 type Flags { bucket: String active: Boolean label: String }",
                &[
                    ("Labels", r#"{bucket: "x", active: "true", label: "left"}"#),
                    (
                        "Flags",
                        r#"{bucket: "x", active: true, label: "right"},
                                  {bucket: "x", active: false, label: "other"}"#,
                    ),
                ],
            )
            .await;
            let bind = |sql: &str| crate::bridge::substitute_params(sql, &[Some("true".into())]);
            let right = rows(
                &handler,
                &mut client,
                "SELECT label FROM Flags WHERE label = 'right'",
            )
            .await;
            assert_eq!(right.len(), 1);
            let joined = bind(
                "SELECT b.label FROM Labels a INNER JOIN Flags b ON a.bucket = b.bucket \
                               WHERE a.active = $1 AND b.active = $1",
            );
            assert_eq!(rows(&handler, &mut client, &joined).await, right);
            let union = bind(
                "SELECT label FROM Labels WHERE active = $1 UNION ALL \
                              SELECT label FROM Flags WHERE active = $1",
            );
            let mut expected = rows(&handler, &mut client, "SELECT label FROM Labels").await;
            expected.extend(right);
            assert_eq!(rows(&handler, &mut client, &union).await, expected);
            let upsert = bind(
                "INSERT INTO Flags (bucket, active, label) VALUES ('x', $1, 'unexpected') \
                               ON CONFLICT (active) DO UPDATE SET label = '+15551234567'",
            );
            handler.execute_sql(&mut client, &upsert).await.unwrap();
            let phone = crate::bridge::substitute_params(
                "SELECT label FROM Flags WHERE active = true AND label = $1",
                &[Some("+15551234567".into())],
            );
            assert_eq!(rows(&handler, &mut client, &phone).await.len(), 1);
        })
        .unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.parameters")]
    fn prepared_join_filters_follow_their_input() {
        let sql = crate::bridge::substitute_params(
            "SELECT a.id FROM users a INNER JOIN flags b ON a.id = b.aid \
             WHERE a.active = $1 AND (b.active = $1)",
            &[Some("false".into())],
        );
        let schemas: Vec<_> = query::parse_sdl(
            "type users { id: Int active: String } type flags { aid: Int active: Boolean }",
        )
        .unwrap()
        .into_iter()
        .map(Arc::new)
        .collect();
        let mut plan = plan(&sql);
        let bound = BoundJoin::bind(&mut plan, &schemas).unwrap();
        let rendered: Vec<_> = bound
            .filters
            .iter()
            .map(|slot| slot.iter().map(Filter::render).collect::<Vec<_>>())
            .collect();
        assert_eq!(
            rendered,
            [
                vec![r#"active: {_eq: "false"}"#],
                vec!["active: {_eq: false}"]
            ]
        );
        assert_eq!(bound.plan.tables[0], "users");
        let join = &bound.plan.joins[0];
        assert_eq!(bound.plan.qualifiers[join.left.slot()], "a");
        assert_eq!(bound.plan.qualifiers[join.right.slot()], "b");
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.join.group_page")]
    fn sql_limit_visits_only_the_needed_database_join_paths() {
        use std::sync::atomic::Ordering;
        const SQL: &str = "SELECT JoinA.label AS a, JoinB.label AS b \
                          FROM JoinA p INNER JOIN JoinB s ON p.bucket = s.bucket";

        let edge = edge::testing::edge();
        edge.block_on(async {
            let input = (0..8)
                .map(|id| format!(r#"{{ bucket: "same\"key", label: "{id}" }}"#))
                .collect::<Vec<_>>()
                .join(", ");
            let (handler, mut client, _remote) = fixture(
                "type JoinA { bucket: String label: String empty: String tags: String }
                 type JoinB { bucket: String label: String }
                 type JoinNumber { ordinal: Int score: Float label: String tags: [String] }",
                &[
                    ("JoinA", &input),
                    ("JoinB", &input),
                    ("JoinNumber", r#"{ ordinal: 3, score: 3.0, label: "three" }"#),
                ],
            )
            .await;

            for key in ["ordinal", "score"] {
                let sql = format!("SELECT s.label FROM JoinNumber p LEFT JOIN JoinNumber s ON p.ordinal = s.{key}");
                let data = rows(&handler, &mut client, &sql).await;
                assert_eq!(data.len(), 1);
                assert_eq!(data[0].field_count, 1);
                assert_eq!(data[0].data.as_ref(), b"\0\0\0\x05three");
            }
            let wildcard = "SELECT JoinA.label AS k, s.* FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket";
            let fields = handler.build_field_infos_for_describe(&client, &format!("{wildcard} LIMIT $1")).await.unwrap();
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
            let required = "SELECT COUNT(*) FROM JoinA a JOIN JoinB b ON a.empty = b.bucket \
                            LEFT JOIN JoinB c ON a.bucket = c.bucket";
            let count = rows(&handler, &mut client, required).await;
            assert_eq!(count[0].data.as_ref(), &[0, 0, 0, 1, b'0']);
            assert_eq!(handler.join_reads.load(Ordering::Relaxed), reads + 1);
            let optional = required.replace("JOIN JoinB b", "LEFT JOIN JoinB b");
            let count = rows(&handler, &mut client, &optional).await;
            assert_eq!(count[0].data.as_ref(), &[0, 0, 0, 2, b'6', b'4']);
            let reads = handler.join_reads.load(Ordering::Relaxed);
            let missing = r#"column "s.nonexistent" does not exist"#;
            let refused = format!(
                "unsupported SQL: {}",
                schema::name_refusal("x } other { _docID")
            );
            let refused = refused.as_str();
            for (sql, code, message) in [
                ("SELECT s.label FROM JoinNumber p LEFT JOIN JoinB s ON p.ordinal = s.label", "42883", "operator does not exist: bigint = text"),
                ("SELECT s.label FROM JoinNumber p INNER JOIN JoinB s ON s.label = p.ordinal", "42883", "operator does not exist: text = bigint"),
                ("SELECT p.label FROM JoinA p JOIN JoinNumber n ON p.tags = n.tags", "42883", "operator does not exist: text = jsonb"),
                ("SELECT p.label FROM JoinA p JOIN JoinNumber n ON n.tags = p.tags", "42883", "operator does not exist: jsonb = text"),
                ("SELECT p.label FROM JoinNumber p JOIN JoinNumber n ON p.tags = n.tags", "0A000", "JOIN ON does not support jsonb equality"),
                ("SELECT p.label FROM JoinA p JOIN JoinB s ON bucket = s.bucket", "42702", "column reference \"bucket\" is ambiguous"),
                ("SELECT p.label FROM JoinA p JOIN JoinNumber n ON p.label = n.label WHERE tags = 'x'", "42702", "column reference \"tags\" is ambiguous"),
                ("SELECT s.nonexistent FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket", "42703", missing),
                ("SELECT p.label, s.nonexistent FROM JoinA p LEFT JOIN JoinB s ON p.empty = s.bucket", "42703", missing),
                ("SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.empty = s.nonexistent", "42703", "column \"s.nonexistent\" does not exist"),
                ("SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.nonexistent = s.bucket", "42703", "column \"p.nonexistent\" does not exist"),
                ("SELECT COUNT(*) FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket GROUP BY s.nonexistent", "42703", "column \"s.nonexistent\" does not exist"),
                ("SELECT COUNT(*) FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket GROUP BY nonexistent", "42703", "column \"nonexistent\" does not exist"),
                ("SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket WHERE p.nonexistent = 1", "42703", "column \"p.nonexistent\" does not exist"),
                ("SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket WHERE nonexistent = 1", "42703", "column \"nonexistent\" does not exist"),
                (r#"SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket WHERE p."x } other { _docID" = 1"#, "42601", refused),
                (r#"SELECT p.label FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket WHERE "x } other { _docID" = 1"#, "42601", refused),
                ("SELECT SUM(JoinB.nonexistent) FROM JoinA p LEFT JOIN JoinB s ON p.bucket = s.bucket", "42703", "column \"JoinB.nonexistent\" does not exist"),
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
                let Err(PgWireError::UserError(error)) = handler.build_field_infos_for_describe(&client, &format!("{sql} LIMIT $1")).await else {
                    panic!("expected Describe to reject {sql}");
                };
                assert_eq!((error.code.as_str(), error.message.as_str()), (code, message));
            }
            assert_eq!(handler.join_reads.load(Ordering::Relaxed), reads);

            let typed = "SELECT n.ordinal FROM JoinA p LEFT JOIN JoinNumber n ON p.bucket = n.label";
            let plain = handler.build_field_infos_for_describe(&client, &format!("{typed} LIMIT $1")).await.unwrap();
            let nested = handler.build_field_infos_for_describe(&client, &format!("({typed}) LIMIT $1")).await.unwrap();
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
            let grouped = "SELECT COUNT(*) AS n FROM JoinA a JOIN JoinB b ON a.bucket = b.bucket \
                           GROUP BY a.label LIMIT 1 OFFSET 2";
            let response = handler.execute_sql(&mut client, grouped).await.unwrap();
            assert_eq!(
                tests::decode(response, &[("n", Type::INT8)]),
                [[Some("8".to_owned())]]
            );
            assert_eq!(handler.join_visits.load(Ordering::Relaxed), 64);

            let grouped = "SELECT a.label, COUNT(*) AS n FROM JoinA AS a \
                           INNER JOIN JoinB AS b ON a.bucket = b.bucket GROUP BY a.label";
            let keys = "SELECT a.label FROM JoinA AS a JOIN JoinB AS b \
                        ON a.bucket = b.bucket GROUP BY a.label";
            let distinct = rows(&handler, &mut client, keys).await;
            assert_eq!(distinct.len(), 8);
            assert_eq!(
                rows(&handler, &mut client, &format!("{keys} LIMIT 1 OFFSET 2")).await,
                &distinct[2..3],
            );
            let groups = rows(&handler, &mut client, grouped).await;
            assert_eq!(groups.len(), 8);
            let page = rows(&handler, &mut client, &format!("({grouped}) LIMIT 1 OFFSET 2")).await;
            assert_eq!(page, &groups[2..3]);
            assert_eq!(handler.join_visits.load(Ordering::Relaxed), 64);
            let by_right = "SELECT s.label AS bucket, COUNT(*) AS n FROM JoinA p \
                LEFT JOIN JoinB s ON s.bucket = p.bucket GROUP BY s.label";
            let header = handler.build_field_infos_for_describe(&client, &format!("{by_right} LIMIT $1")).await.unwrap();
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
            for query in [SQL, keys, grouped] {
                let empty = rows(&handler, &mut client, &format!("{query} LIMIT 0")).await;
                assert!(empty.is_empty());
                assert_eq!(handler.join_visits.load(Ordering::Relaxed), 0);
                assert_eq!(handler.join_reads.load(Ordering::Relaxed), reads);
            }

            let filtered =
                "SELECT COUNT(DISTINCT a.label) AS lefts, COUNT(DISTINCT b.label) AS rights \
                            FROM JoinA a JOIN JoinB b ON a.bucket = b.bucket \
                            WHERE a.label <> '2' AND b.label = '2' GROUP BY a.bucket";
            let response = handler.execute_sql(&mut client, filtered).await.unwrap();
            assert_eq!(
                tests::decode(response, &[("lefts", Type::INT8), ("rights", Type::INT8)]),
                [[Some("7".to_owned()), Some("1".to_owned())]]
            );
        })
        .unwrap();
    }

    #[test]
    fn an_offset_skips_complete_paths_in_order() {
        let plan = plan(INNER);
        let docs = [primary(), docs()];
        let all = walk(&mut JoinWalker::new(&plan, &docs), 0, usize::MAX);
        let mut walker = JoinWalker::new(&plan, &docs);
        assert_eq!(walk(&mut walker, 1, 1), all[1..2]);
        assert_eq!(walker.visited, 2);
    }

    #[test]
    fn empty_inputs_emit_only_what_the_join_type_allows() {
        let inner = plan(INNER);
        let empty_primary = [vec![], docs()];
        assert!(walk(&mut JoinWalker::new(&inner, &empty_primary), 0, usize::MAX).is_empty());
        let empty_joined = [primary(), vec![]];
        let left = plan(LEFT);
        let out = walk(&mut JoinWalker::new(&left, &empty_joined), 0, usize::MAX);
        assert_eq!(out.len(), 2, "one null extension per primary row");
        assert!(out.iter().all(|row| row[1].1.is_none()));
        assert!(walk(&mut JoinWalker::new(&inner, &empty_joined), 0, usize::MAX).is_empty());
    }

    /// A repeated table has distinct bindings. The earlier one remains
    /// accessible when the latest LEFT join misses, without filling its slot.
    #[test]
    fn a_repeated_table_name_resolves_to_the_latest_matched_row() {
        let plan = plan(
            "SELECT latest.w, earlier.w FROM a \
             JOIN b first_b ON a.id = first_b.pid \
             LEFT JOIN b second_b ON first_b.v = second_b.v \
             LEFT JOIN c latest ON second_b.k = latest.k \
             JOIN c earlier ON first_b.k = earlier.k",
        );
        let docs = [
            primary(),
            vec![
                json!({"pid": 1, "v": "x", "k": "first"}),
                json!({"pid": 2, "v": "unmatched", "k": "first"}),
            ],
            vec![json!({"v": "x", "k": "second"})],
            vec![json!({"k": "second", "w": "latest"})],
            vec![json!({"k": "first", "w": "earlier"})],
        ];
        let rows = walk(&mut JoinWalker::new(&plan, &docs), 0, usize::MAX);
        assert_eq!(
            rows,
            [
                [
                    ("w", Some(&json!("latest"))),
                    ("w", Some(&json!("earlier")))
                ],
                [("w", None), ("w", Some(&json!("earlier")))],
            ]
        );
    }

    #[test]
    fn join_keys_match_only_non_null_scalars_of_the_same_kind() {
        let plan = plan(INNER);
        let docs = [
            vec![json!({"id":1}), json!({"id":null})],
            vec![
                json!({"pid":1.0, "v":"number"}),
                json!({"pid":"1", "v":"string"}),
                json!({"pid":null, "v":"null"}),
            ],
        ];
        let mut budget = Budget::DEFAULT;
        let on = vec![OnTypes {
            left: Type::INT8,
            right: Type::JSONB,
        }];
        let mut walker = JoinWalker::bound(&plan, &docs, on, &mut budget)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(
            walk(&mut walker, 0, usize::MAX),
            [[("a_id", Some(&json!(1))), ("b_v", Some(&json!("number")))]]
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.joins")]
    fn datetime_keys_compare_instants_but_text_keys_compare_spelling() {
        let collection = Arc::new(
            query::parse_sdl("type Event { stamp: DateTime spelling: String label: String }")
                .unwrap()
                .remove(0),
        );
        let sources = [collection.clone(), collection];
        let utc = "2026-01-01T00:00:00Z";
        let offset = "2026-01-01T01:00:00+01:00";
        let documents = [
            vec![
                json!({"stamp": utc, "spelling": utc}),
                json!({"stamp": null}),
            ],
            vec![
                json!({"stamp": offset, "spelling": offset, "label": "same instant"}),
                json!({"stamp": "2026-01-01T01:00:00Z", "label": "later"}),
                json!({"stamp": null, "label": "null"}),
            ],
        ];
        for (key, expected) in [("stamp", Some("same instant")), ("spelling", None)] {
            let mut query = plan(&format!(
                "SELECT b.label FROM Event a LEFT JOIN Event b ON a.{key} = b.{key}"
            ));
            let bound = BoundJoin::bind(&mut query, &sources).unwrap();
            let mut budget = Budget::DEFAULT;
            let mut walker = JoinWalker::bound(bound.plan, &documents, bound.on, &mut budget)
                .now_or_never()
                .unwrap()
                .unwrap();
            let rows = walk(&mut walker, 0, usize::MAX);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0][0].1.and_then(Value::as_str), expected);
            assert_eq!(rows[1][0].1, None);
        }
    }

    #[test]
    fn a_chained_clause_reads_its_key_from_the_previous_table() {
        let plan = plan("SELECT b.v, c.w FROM a JOIN b ON a.id = b.pid JOIN c ON b.v = c.v");
        let docs = [
            primary(),
            docs(),
            vec![json!({"v": "x", "w": "p"}), json!({"v": "x", "w": "q"})],
        ];
        let rows = walk(&mut JoinWalker::new(&plan, &docs), 0, usize::MAX);
        assert_eq!(
            rows,
            [
                [("v", Some(&json!("x"))), ("w", Some(&json!("p")))],
                [("v", Some(&json!("x"))), ("w", Some(&json!("q")))],
            ]
        );
    }
}
