//! Zero-copy `sagax` execution driver and direct columnar JSON sink.

use std::cell::RefCell;

use sagax::{
    ColumnData, DataChunk, KeptPlan, ParamValue, Result as SagaxResult, ResumeInput, RowEntry,
    RowPage, RowSink, SagaxError, ScalarValue, SinkStatus, Step,
};
use schema::CollectionVersion;
use serde_json::{Map, Value as JsonValue};

use super::lower::{
    ColumnRender, DocIdMode, LoweredQuery, OutputField, OutputFieldKind, OutputKind,
};
use super::{with_thread_workspace, SagaxRuntime};
use crate::error::{QueryError, Result};
use crate::fetcher::{
    DocFetcher, RawDocEntry, RawDocStream, RAW_PAGE_MAX_BYTES, RAW_PAGE_MAX_DOCS,
};
use crate::mapper::AggregateType;
use crate::plan::aggregate::SumOp;

const WORK_BUDGET: usize = 1_000_000;

const INLINE_PARAMS: usize = 16;

trait ParamRefsCallback<R>: FnOnce(&[ParamValue<'_>]) -> R {}

impl<R, F> ParamRefsCallback<R> for F where F: FnOnce(&[ParamValue<'_>]) -> R {}

fn with_param_refs<R>(params: &[ScalarValue], f: impl ParamRefsCallback<R>) -> R {
    if params.len() <= INLINE_PARAMS {
        let mut buf: [ParamValue<'_>; INLINE_PARAMS] = [ParamValue::Null; INLINE_PARAMS];
        for (dst, src) in buf.iter_mut().zip(params.iter()) {
            *dst = scalar_to_param(src);
        }
        f(&buf[..params.len()])
    } else {
        let owned: Vec<ParamValue<'_>> = params.iter().map(scalar_to_param).collect();
        f(&owned)
    }
}

struct CachedSingleDocPlan {
    runtime_id: u64,
    version_id: String,
    plan_bytes: Vec<u8>,
    prep: KeptPlan,
}

thread_local! {
    static LAST_SINGLE_DOC_PLAN: RefCell<Option<CachedSingleDocPlan>> = const { RefCell::new(None) };
}

fn eval_single_doc_with_cached_plan(
    prep: &mut KeptPlan,
    params: &[ScalarValue],
    entry: &RowEntry<'_>,
) -> Result<bool> {
    with_thread_workspace(|ws| {
        with_param_refs(params, |param_refs| {
            prep.eval_single_doc(ws, param_refs, entry)
        })
    })
    .map_err(|e| QueryError::execution(format!("sagax single-doc eval error: {e}")))
}

#[inline]
fn scalar_to_param(v: &ScalarValue) -> ParamValue<'_> {
    match v {
        ScalarValue::Null => ParamValue::Null,
        ScalarValue::Bool(b) => ParamValue::Bool(*b),
        ScalarValue::Int64(i) => ParamValue::Int64(*i),
        ScalarValue::Float64(f) => ParamValue::Float64(*f),
        ScalarValue::Timestamp(t) => ParamValue::Timestamp(*t),
        ScalarValue::String(s) => ParamValue::String(s.as_str()),
        ScalarValue::Bytes(b) => ParamValue::Bytes(b.as_slice()),
        ScalarValue::List(l) => ParamValue::List(l.as_slice()),
        ScalarValue::FixedVector(v) => ParamValue::FixedVector(v.as_slice()),
        ScalarValue::Json(_) => ParamValue::Null,
    }
}

#[inline]
fn f64_to_defradb_json(f: f64, render: ColumnRender, non_finite: &mut Option<f64>) -> JsonValue {
    let f = match render {
        ColumnRender::Projection { is_float32: true } => document::encoding::widen_f32(f as f32),
        _ => f,
    };
    if !f.is_finite() {
        non_finite.get_or_insert(f);
        return JsonValue::Null;
    }
    match render {
        ColumnRender::Projection { .. } => {
            document::encoding::float64_to_json(f).expect("finite float is a JSON number")
        }
        ColumnRender::Aggregate(AggregateType::Sum) => {
            let has_float = f.fract() != 0.0 || (f == 0.0 && f.is_sign_negative());
            SumOp::sum_to_json(f, has_float)
        }
        ColumnRender::Aggregate(_) => JsonValue::from(f),
    }
}

#[inline]
fn zero_for_null(render: ColumnRender) -> JsonValue {
    match render {
        ColumnRender::Aggregate(AggregateType::Average) => serde_json::Number::from_f64(0.0)
            .map(JsonValue::Number)
            .unwrap_or_else(|| JsonValue::Number(0.into())),
        ColumnRender::Aggregate(AggregateType::Sum) => JsonValue::Number(0.into()),
        _ => JsonValue::Null,
    }
}

/// Streaming `sagax` sink that renders emitted columnar chunks directly into JSON
/// without boxing intermediate [`ScalarValue`]s on hot paths.
pub(crate) struct JsonRowSink<'a> {
    output: &'a OutputKind,
    rows: Vec<Map<String, JsonValue>>,
    late_short_ids: Vec<u64>,
    late_short_id_col: Option<usize>,
    top_agg_value: Option<JsonValue>,
    /// The first NaN or infinity a row held; the query then fails as the row engine's does.
    non_finite: Option<f64>,
}

impl<'a> JsonRowSink<'a> {
    pub(crate) fn new(output: &'a OutputKind, doc_id_mode: DocIdMode) -> Self {
        let late_short_id_col = match doc_id_mode {
            DocIdMode::LateResolve { short_id_col } => Some(short_id_col),
            _ => None,
        };
        Self {
            output,
            rows: Vec::new(),
            late_short_ids: Vec::new(),
            late_short_id_col,
            top_agg_value: None,
            non_finite: None,
        }
    }

    fn render_constant(kind: &OutputFieldKind) -> JsonValue {
        match kind {
            OutputFieldKind::ConstBool(b) => JsonValue::Bool(*b),
            OutputFieldKind::TypeName(name) => JsonValue::String(name.clone()),
            _ => JsonValue::Null,
        }
    }

    #[inline]
    fn render_chunk_cell(
        col: &sagax::ColumnVector,
        row_idx: usize,
        kind: &OutputFieldKind,
        non_finite: &mut Option<f64>,
    ) -> JsonValue {
        match kind {
            OutputFieldKind::ConstBool(_)
            | OutputFieldKind::TypeName(_)
            | OutputFieldKind::LateDocId => Self::render_constant(kind),
            OutputFieldKind::EagerDocId { .. } => {
                if !col.validity.is_valid(row_idx) {
                    return JsonValue::Null;
                }
                match &col.data {
                    ColumnData::Bytes(views) => {
                        // SAFETY: `chunk` arena and row slices remain live throughout `emit_chunk`.
                        let bytes = unsafe { views[row_idx].as_bytes() };
                        match std::str::from_utf8(bytes) {
                            Ok(s) => JsonValue::String(s.to_owned()),
                            Err(_) => JsonValue::Null,
                        }
                    }
                    ColumnData::String(views) => {
                        // SAFETY: `chunk` arena and row slices remain live throughout `emit_chunk`.
                        let bytes = unsafe { views[row_idx].as_bytes() };
                        JsonValue::String(String::from_utf8_lossy(bytes).into_owned())
                    }
                    _ => JsonValue::Null,
                }
            }
            OutputFieldKind::Col { render, .. } => {
                if !col.validity.is_valid(row_idx) {
                    return zero_for_null(*render);
                }
                match &col.data {
                    ColumnData::Null => zero_for_null(*render),
                    ColumnData::Bool(vals) => JsonValue::Bool(vals[row_idx] != 0),
                    ColumnData::Int64(vals) => JsonValue::Number(vals[row_idx].into()),
                    ColumnData::Float64(vals) => {
                        f64_to_defradb_json(vals[row_idx], *render, non_finite)
                    }
                    ColumnData::Timestamp(vals) => JsonValue::Number(vals[row_idx].into()),
                    ColumnData::String(views) => {
                        // SAFETY: `chunk` arena and row slices remain live throughout `emit_chunk`.
                        let bytes = unsafe { views[row_idx].as_bytes() };
                        match std::str::from_utf8(bytes) {
                            Ok(s) => JsonValue::String(s.to_owned()),
                            Err(_) => {
                                JsonValue::String(String::from_utf8_lossy(bytes).into_owned())
                            }
                        }
                    }
                    ColumnData::Bytes(views) => {
                        // SAFETY: `chunk` arena and row slices remain live throughout `emit_chunk`.
                        let bytes = unsafe { views[row_idx].as_bytes() };
                        document::encoding::bytes_to_json(bytes)
                    }
                    _ => JsonValue::Null,
                }
            }
        }
    }

    #[inline]
    fn render_scalar_cell(
        val: &ScalarValue,
        kind: &OutputFieldKind,
        non_finite: &mut Option<f64>,
    ) -> JsonValue {
        match kind {
            OutputFieldKind::ConstBool(b) => JsonValue::Bool(*b),
            OutputFieldKind::TypeName(name) => JsonValue::String(name.clone()),
            OutputFieldKind::LateDocId => JsonValue::Null,
            OutputFieldKind::EagerDocId { .. } => match val {
                ScalarValue::Null => JsonValue::Null,
                ScalarValue::Bytes(b) => match std::str::from_utf8(b) {
                    Ok(s) => JsonValue::String(s.to_owned()),
                    Err(_) => JsonValue::Null,
                },
                ScalarValue::String(s) => JsonValue::String(s.clone()),
                _ => JsonValue::Null,
            },
            OutputFieldKind::Col { render, .. } => scalar_to_json(val, *render, non_finite),
        }
    }

    fn record_chunk_row(&mut self, chunk: &DataChunk, r: usize, fields: &[OutputField]) {
        if let Some(sid_col) = self.late_short_id_col {
            let sid = match chunk.columns.get(sid_col) {
                Some(col) => match &col.data {
                    ColumnData::Int64(v) if col.validity.is_valid(r) => {
                        v.get(r).map_or(0, |id| *id as u64)
                    }
                    _ => 0,
                },
                None => 0,
            };
            self.late_short_ids.push(sid);
        }

        let mut map = Map::with_capacity(fields.len());
        for f in fields {
            let val = match &f.kind {
                OutputFieldKind::Col { col_idx, .. } | OutputFieldKind::EagerDocId { col_idx } => {
                    chunk.columns.get(*col_idx).map_or(JsonValue::Null, |col| {
                        Self::render_chunk_cell(col, r, &f.kind, &mut self.non_finite)
                    })
                }
                constant => Self::render_constant(constant),
            };
            map.insert(f.key.clone(), val);
        }
        self.rows.push(map);
    }
}

impl RowSink for JsonRowSink<'_> {
    fn emit_chunk(&mut self, chunk: &DataChunk) -> SagaxResult<Option<usize>> {
        if chunk.selection.is_empty() {
            return Ok(Some(0));
        }

        match self.output {
            OutputKind::Rows { fields, .. } => {
                let n = chunk.selection.len();
                self.rows.reserve(n);
                if self.late_short_id_col.is_some() {
                    self.late_short_ids.reserve(n);
                }
                if chunk.selection.is_flat() {
                    for r in 0..n {
                        self.record_chunk_row(chunk, r, fields);
                    }
                } else if let Some(indices) = chunk.selection.indices() {
                    for &r_u16 in indices {
                        self.record_chunk_row(chunk, r_u16 as usize, fields);
                    }
                } else {
                    for pos in 0..n {
                        let r = chunk.selection.get(pos) as usize;
                        self.record_chunk_row(chunk, r, fields);
                    }
                }
                Ok(Some(n))
            }
            OutputKind::TopLevelAggregate {
                agg_type,
                empty_zero,
            } => {
                let row_idx = if chunk.selection.is_flat() {
                    0usize
                } else {
                    match chunk.selection.indices().and_then(|idxs| idxs.first()) {
                        Some(&idx) => idx as usize,
                        None => return Ok(Some(0)),
                    }
                };
                if let Some(col) = chunk.columns.first() {
                    let v = if !col.validity.is_valid(row_idx) {
                        ScalarValue::Null
                    } else {
                        // SAFETY: single scalar cell extracted once at end of aggregate.
                        unsafe { col.get_scalar(row_idx) }
                    };
                    self.top_agg_value = Some(format_top_level_aggregate(
                        &v,
                        *agg_type,
                        *empty_zero,
                        &mut self.non_finite,
                    ));
                }
                Ok(Some(1))
            }
        }
    }

    fn emit_row(&mut self, row: &[ScalarValue]) -> SagaxResult<SinkStatus> {
        match self.output {
            OutputKind::Rows { fields, .. } => {
                if let Some(sid_col) = self.late_short_id_col {
                    let sid = match row.get(sid_col) {
                        Some(ScalarValue::Int64(v)) => *v as u64,
                        _ => 0,
                    };
                    self.late_short_ids.push(sid);
                }
                let mut map = Map::with_capacity(fields.len());
                for f in fields {
                    let val = match &f.kind {
                        OutputFieldKind::Col { col_idx, .. }
                        | OutputFieldKind::EagerDocId { col_idx } => {
                            let sv = row.get(*col_idx).unwrap_or(&ScalarValue::Null);
                            Self::render_scalar_cell(sv, &f.kind, &mut self.non_finite)
                        }
                        OutputFieldKind::LateDocId
                        | OutputFieldKind::ConstBool(_)
                        | OutputFieldKind::TypeName(_) => Self::render_scalar_cell(
                            &ScalarValue::Null,
                            &f.kind,
                            &mut self.non_finite,
                        ),
                    };
                    map.insert(f.key.clone(), val);
                }
                self.rows.push(map);
                Ok(SinkStatus::Ok)
            }
            OutputKind::TopLevelAggregate {
                agg_type,
                empty_zero,
            } => {
                let v = row.first().unwrap_or(&ScalarValue::Null);
                self.top_agg_value = Some(format_top_level_aggregate(
                    v,
                    *agg_type,
                    *empty_zero,
                    &mut self.non_finite,
                ));
                Ok(SinkStatus::Ok)
            }
        }
    }
}

fn scalar_to_json(
    val: &ScalarValue,
    render: ColumnRender,
    non_finite: &mut Option<f64>,
) -> JsonValue {
    match val {
        ScalarValue::Null => zero_for_null(render),
        ScalarValue::Bool(b) => JsonValue::Bool(*b),
        ScalarValue::Int64(i) | ScalarValue::Timestamp(i) => JsonValue::Number((*i).into()),
        ScalarValue::Float64(f) => f64_to_defradb_json(*f, render, non_finite),
        ScalarValue::String(s) => JsonValue::String(s.clone()),
        ScalarValue::Bytes(b) => document::encoding::bytes_to_json(b),
        _ => JsonValue::Null,
    }
}

fn format_top_level_aggregate(
    val: &ScalarValue,
    agg_type: AggregateType,
    empty_zero: bool,
    non_finite: &mut Option<f64>,
) -> JsonValue {
    match val {
        ScalarValue::Float64(f) if !f.is_finite() => {
            non_finite.get_or_insert(*f);
            JsonValue::Null
        }
        ScalarValue::Null => {
            if empty_zero {
                JsonValue::Number(0.into())
            } else {
                JsonValue::Null
            }
        }
        ScalarValue::Int64(i) => match agg_type {
            AggregateType::Average => {
                let f = *i as f64;
                serde_json::Number::from_f64(f)
                    .map(JsonValue::Number)
                    .unwrap_or_else(|| JsonValue::Number(0.into()))
            }
            _ => JsonValue::Number((*i).into()),
        },
        ScalarValue::Float64(f) => match agg_type {
            AggregateType::Average => serde_json::Number::from_f64(*f)
                .map(JsonValue::Number)
                .unwrap_or(JsonValue::Null),
            AggregateType::Sum => SumOp::sum_to_json(*f, f.fract() != 0.0),
            AggregateType::Min | AggregateType::Max => {
                if f.is_finite()
                    && *f == f.floor()
                    && *f >= (i64::MIN as f64)
                    && *f <= (i64::MAX as f64)
                {
                    JsonValue::Number((*f as i64).into())
                } else {
                    serde_json::Number::from_f64(*f)
                        .map(JsonValue::Number)
                        .unwrap_or(JsonValue::Null)
                }
            }
            AggregateType::Count => JsonValue::Number((*f as i64).into()),
        },
        other => scalar_to_json(other, ColumnRender::Aggregate(agg_type), non_finite),
    }
}

enum StreamDriveStep {
    NeedPage,
    Yield,
    Done,
}

/// Why a compiled run stopped before its end.
#[derive(Debug)]
enum RunError {
    /// The caller's to hear about: storage, an access refusal, a limit.
    Returned(QueryError),
    /// The compiled engine's own failure: the usual path answers instead.
    Engine(SagaxError),
}

/// Whether `error`, raised at a start, on a page or on a resume, is the
/// compiled engine's own failure. Every variant but the memory budget is,
/// including any a newer engine adds.
fn failure_of(error: SagaxError) -> RunError {
    match error {
        // Running the query again would use the memory the budget refused.
        SagaxError::MemoryBudgetExceeded { .. } => RunError::Returned(QueryError::execution(
            format!("sagax execution error: {error}"),
        )),
        _ => RunError::Engine(error),
    }
}

/// `error`'s variant name, and its text unless that can carry a value from a
/// document or the request: evaluation and row decoding errors format the
/// values they were given. A variant not named here, such as one a newer
/// engine adds, may too.
pub(super) fn describe_failure(error: &SagaxError) -> (&'static str, Option<String>) {
    let kind = match error {
        SagaxError::Execution(_) => return ("Execution", None),
        SagaxError::Layout(_) => return ("Layout", None),
        SagaxError::InvalidPlan(_) => "InvalidPlan",
        SagaxError::TypeCheck(_) => "TypeCheck",
        SagaxError::ParamMismatch { .. } => "ParamMismatch",
        SagaxError::BytecodeVerify(_) => "BytecodeVerify",
        SagaxError::ColumnBatch(_) => "ColumnBatch",
        SagaxError::Spill(_) => "Spill",
        SagaxError::Protocol(_) => "Protocol",
        SagaxError::JitRejected(_) => "JitRejected",
        SagaxError::JitLoad(_) => "JitLoad",
        SagaxError::Unsupported(_) => "Unsupported",
        _ => return ("Other", None),
    };
    (kind, Some(error.to_string()))
}

/// What a step of a flat collection scan asks for next.
fn next_drive_step(step: SagaxResult<Step>) -> std::result::Result<StreamDriveStep, RunError> {
    match step.map_err(failure_of)? {
        Step::NeedPage(_) => Ok(StreamDriveStep::NeedPage),
        Step::Yield => Ok(StreamDriveStep::Yield),
        Step::Done => Ok(StreamDriveStep::Done),
        Step::NeedKeys(_) | Step::Host(_) => Err(failure_of(SagaxError::Protocol(
            "unexpected NeedKeys/Host step in flat collection scan".to_owned(),
        ))),
    }
}

fn step_run_with_page(
    run: &mut sagax::QueryRun,
    page: &[RawDocEntry],
    page_id: u64,
    doc_id_mode: DocIdMode,
    sink: &mut JsonRowSink<'_>,
) -> std::result::Result<StreamDriveStep, RunError> {
    let entries: Vec<RowEntry<'_>> = page
        .iter()
        .map(|raw| RowEntry {
            key: &[],
            value: raw.raw_bytes.as_ref(),
            doc_id: match doc_id_mode {
                DocIdMode::Eager => raw.doc_id.as_deref().map(str::as_bytes),
                _ => None,
            },
            deleted: raw.deleted,
            version: raw.short_id,
        })
        .collect();
    next_drive_step(run.resume(
        Some(ResumeInput::Page(RowPage {
            page_id,
            entries: &entries,
        })),
        WORK_BUDGET,
        sink,
    ))
}

fn step_run_continue(
    run: &mut sagax::QueryRun,
    sink: &mut JsonRowSink<'_>,
) -> std::result::Result<StreamDriveStep, RunError> {
    next_drive_step(run.resume(None, WORK_BUDGET, sink))
}

/// Execute `prep` over bounded pages pulled from `stream`, yielding between
/// pages and `Step::Yield` pauses and never holding `Workspace` across `.await`.
async fn run_prepared_stream(
    prep: &KeptPlan,
    params: &[ScalarValue],
    stream: &mut dyn RawDocStream,
    doc_id_mode: DocIdMode,
    sink: &mut JsonRowSink<'_>,
) -> std::result::Result<(), RunError> {
    let mut inline = [ParamValue::Null; INLINE_PARAMS];
    let spilled: Vec<ParamValue<'_>>;
    let param_refs: &[ParamValue<'_>] = if params.len() <= INLINE_PARAMS {
        for (dst, src) in inline.iter_mut().zip(params) {
            *dst = scalar_to_param(src);
        }
        &inline[..params.len()]
    } else {
        spilled = params.iter().map(scalar_to_param).collect();
        &spilled
    };
    let mut run =
        with_thread_workspace(|ws| prep.start_in_workspace(ws, param_refs)).map_err(failure_of)?;

    let mut page_id: u64 = 1;
    let mut eof = false;
    let mut next_step = step_run_continue(&mut run, sink);
    loop {
        match next_step {
            Ok(StreamDriveStep::Done) => break,
            Ok(StreamDriveStep::Yield) => {
                workers::yield_now().await;
                next_step = step_run_continue(&mut run, sink);
            }
            Ok(StreamDriveStep::NeedPage) => {
                let page = if eof {
                    Vec::new()
                } else {
                    match stream
                        .next_page(RAW_PAGE_MAX_DOCS, RAW_PAGE_MAX_BYTES)
                        .await
                    {
                        Ok(p) => {
                            if p.is_empty() {
                                eof = true;
                            } else {
                                workers::yield_now().await;
                            }
                            p
                        }
                        Err(err) => {
                            next_step = Err(RunError::Returned(err));
                            break;
                        }
                    }
                };
                let cur_page_id = page_id;
                page_id = page_id.saturating_add(1);
                next_step = step_run_with_page(&mut run, &page, cur_page_id, doc_id_mode, sink);
            }
            Err(err) => {
                next_step = Err(err);
                break;
            }
        }
    }

    // A run the engine failed in is dropped whole, its scratch never reused.
    if !matches!(next_step, Err(RunError::Engine(_))) {
        with_thread_workspace(|ws| {
            run.recycle_into(ws);
        });
    }
    next_step.map(|_| ())
}

/// Evaluate a filter-only prepared query plan against a single raw `DFV\x01` document slice
/// without allocating a full `Document`. Useful for P2P / subscription event gating.
pub fn eval_single_doc_raw(
    runtime: &SagaxRuntime,
    collection: &std::sync::Arc<CollectionVersion>,
    plan_bytes: &[u8],
    params: &[ScalarValue],
    raw_bytes: &[u8],
    doc_id: Option<&[u8]>,
) -> Result<bool> {
    let entry = RowEntry {
        key: &[],
        value: raw_bytes,
        doc_id,
        deleted: false,
        version: 0,
    };
    LAST_SINGLE_DOC_PLAN.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(ref mut cached) = *slot {
            if cached.runtime_id == runtime.runtime_id
                && cached.version_id == collection.version_id
                && cached.plan_bytes.as_slice() == plan_bytes
            {
                return eval_single_doc_with_cached_plan(&mut cached.prep, params, &entry);
            }
        }
        runtime.binding(collection)?;
        let mut local_prep = runtime
            .prepare_kept(plan_bytes)
            .map_err(|e| QueryError::execution(format!("sagax prepare error: {e}")))?;
        let matched = eval_single_doc_with_cached_plan(&mut local_prep, params, &entry)?;
        *slot = Some(CachedSingleDocPlan {
            runtime_id: runtime.runtime_id,
            version_id: collection.version_id.clone(),
            plan_bytes: plan_bytes.to_vec(),
            prep: local_prep,
        });
        Ok(matched)
    })
}

/// Compile and return encoded `Filter(Scan)` plan bytes matching `pred` for subscription/event use.
pub fn compile_collection_filter(
    runtime: &SagaxRuntime,
    collection: &std::sync::Arc<CollectionVersion>,
    field_names: &[&str],
    pred: sagax::Expr,
    param_types: Vec<sagax::DataType>,
) -> Result<Vec<u8>> {
    let binding = runtime.binding(collection)?;
    let mut projection = Vec::with_capacity(field_names.len());
    for &name in field_names {
        let Some((fid, _)) = binding.compared_field(name) else {
            return Err(QueryError::execution(format!(
                "unsupported scalar field '{}' in sagax subscription filter",
                name
            )));
        };
        projection.push(fid);
    }
    let spec = sagax::PlanSpec {
        param_types,
        root: sagax::PlanNode::Filter {
            input: Box::new(sagax::PlanNode::Scan {
                collection: binding.id,
                projection,
                reverse: false,
                include_meta: false,
            }),
            predicates: vec![pred],
        },
    };
    let mut buf = Vec::new();
    sagax::encode_plan(&spec, &mut buf)
        .map_err(|e| QueryError::execution(format!("sagax plan encode error: {e}")))?;
    let _ = runtime.prepare_kept(&buf);
    Ok(buf)
}

/// What a compiled run of a query came to.
pub(crate) enum Compiled {
    Answered(JsonValue),
    /// The fetcher or the plan does not serve this read (a lens-migrated
    /// collection, an owed index, a non-finite aggregate): the usual path
    /// answers.
    Declined,
    /// The engine failed, which is recorded: the usual path answers and the
    /// request makes no other compiled run.
    Failed,
}

/// Execute `lowered` against `fetcher` using bounded streaming pages.
pub(crate) async fn execute_lowered(
    runtime: &SagaxRuntime,
    lowered: &LoweredQuery,
    fetcher: &dyn DocFetcher,
) -> Result<Compiled> {
    let need_eager_doc_id = matches!(lowered.doc_id_mode, DocIdMode::Eager);

    let mut stream = if let Some(ref ip) = lowered.index_scan {
        let Some(s) = fetcher
            .open_raw_index_stream(
                &lowered.collection_name,
                &lowered.version_id,
                &ip.params,
                lowered.show_deleted,
                need_eager_doc_id,
                ip.limit_hint,
            )
            .await?
        else {
            return Ok(Compiled::Declined);
        };
        s
    } else {
        let Some(s) = fetcher
            .open_raw_collection_stream(
                &lowered.collection_name,
                &lowered.version_id,
                lowered.show_deleted,
                need_eager_doc_id,
                lowered.raw_scan_limit_hint,
            )
            .await?
        else {
            return Ok(Compiled::Declined);
        };
        s
    };

    let mut sink = JsonRowSink::new(&lowered.output, lowered.doc_id_mode);
    if let Err(err) = run_prepared_stream(
        &lowered.prepared,
        &lowered.params,
        stream.as_mut(),
        lowered.doc_id_mode,
        &mut sink,
    )
    .await
    {
        return match err {
            RunError::Engine(error) => {
                runtime.record_failure(lowered, &error);
                stream.close().await?;
                Ok(Compiled::Failed)
            }
            RunError::Returned(error) => {
                let _ = stream.close().await;
                if matches!(error, QueryError::IndexScanOutgrown) {
                    Ok(Compiled::Declined)
                } else {
                    Err(error)
                }
            }
        };
    }

    if let Some(value) = sink.non_finite {
        let _ = stream.close().await;
        return match lowered.output {
            OutputKind::TopLevelAggregate { .. }
            | OutputKind::Rows {
                aggregated: true, ..
            } => Ok(Compiled::Declined),
            OutputKind::Rows { .. } => Err(crate::json_convert::non_finite(value)),
        };
    }

    let result = match &lowered.output {
        OutputKind::TopLevelAggregate { empty_zero, .. } => {
            if let Some(val) = sink.top_agg_value {
                val
            } else if *empty_zero {
                JsonValue::Number(0.into())
            } else {
                JsonValue::Null
            }
        }
        OutputKind::Rows { fields, .. } => {
            if !sink.late_short_ids.is_empty() {
                let doc_id_keys: Vec<&str> = fields
                    .iter()
                    .filter(|f| matches!(f.kind, OutputFieldKind::LateDocId))
                    .map(|f| f.key.as_str())
                    .collect();
                if !doc_id_keys.is_empty() {
                    let mut offset = 0;
                    for chunk in sink.late_short_ids.chunks(RAW_PAGE_MAX_DOCS) {
                        let resolved = match stream.resolve_doc_ids(chunk).await {
                            Ok(r) => r,
                            Err(err) => {
                                let _ = stream.close().await;
                                return Err(err);
                            }
                        };
                        for (i, doc_id_opt) in resolved.into_iter().enumerate() {
                            let Some(row_map) = sink.rows.get_mut(offset + i) else {
                                break;
                            };
                            let json_id =
                                doc_id_opt.map(JsonValue::String).unwrap_or(JsonValue::Null);
                            for key in &doc_id_keys {
                                row_map.insert((*key).to_owned(), json_id.clone());
                            }
                        }
                        offset += chunk.len();
                    }
                }
            }
            JsonValue::Array(sink.rows.into_iter().map(JsonValue::Object).collect())
        }
    };

    stream.close().await?;
    Ok(Compiled::Answered(result))
}

#[cfg(test)]
mod float_json_tests {
    use super::{f64_to_defradb_json, ColumnRender};

    #[test]
    fn streaming_float64_boundary_is_an_exact_json_integer() {
        let boundary = 1_u64 << 63;
        let json = f64_to_defradb_json(
            boundary as f64,
            ColumnRender::Projection { is_float32: false },
            &mut None,
        );
        assert_eq!(json.as_u64(), Some(boundary));
    }
}

#[cfg(test)]
mod failure_tests {
    use super::{describe_failure, failure_of, RunError, SagaxError};

    #[test]
    fn a_failure_that_can_quote_a_value_is_logged_by_its_name_alone() {
        for error in [
            SagaxError::Execution("NOT on Utf8(\"secret\")".to_owned()),
            SagaxError::Layout("unsupported value: String(\"secret\")".to_owned()),
        ] {
            assert_eq!(describe_failure(&error).1, None);
        }
        let (kind, detail) = describe_failure(&SagaxError::Protocol("no such step".to_owned()));
        assert_eq!(kind, "Protocol");
        assert_eq!(detail.as_deref(), Some("protocol error: no such step"));
        // A variant nothing names, as a newer engine's would be.
        let unnamed = SagaxError::InvalidCacheConfig("secret".to_owned());
        assert_eq!(describe_failure(&unnamed), ("Other", None));
    }

    #[test]
    fn only_the_memory_budget_of_the_engines_errors_is_returned() {
        let budget = SagaxError::MemoryBudgetExceeded {
            requested: 8,
            available: 0,
        };
        assert!(matches!(
            failure_of(budget),
            RunError::Returned(error) if error.to_string().contains("memory budget exceeded")
        ));
        for error in [
            SagaxError::Layout(String::new()),
            SagaxError::Execution(String::new()),
            SagaxError::Spill(String::new()),
            SagaxError::Protocol(String::new()),
            SagaxError::CacheClosed,
        ] {
            assert!(matches!(failure_of(error), RunError::Engine(_)));
        }
    }
}
