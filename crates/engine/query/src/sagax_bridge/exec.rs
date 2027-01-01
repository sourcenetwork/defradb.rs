//! Zero-copy `sagax` execution driver and direct columnar JSON sink.

use std::cell::RefCell;

use sagax::{
    AccessGateMode, ColumnData, DataChunk, KeptPlan, ParamValue, Result as SagaxResult,
    ResumeInput, RowEntry, RowPage, RowSink, ScalarValue, SinkStatus, Step,
};
use schema::CollectionVersion;
use serde_json::{Map, Value as JsonValue};

use super::access::{map_read_access_error, plan_session, QueryAccessContext};
use super::lower::{
    ColumnRender, DocIdMode, LoweredQuery, OutputField, OutputFieldKind, OutputKind,
};
use super::{with_thread_workspace, SagaxRuntime};
use crate::error::{QueryError, Result};
use crate::fetcher::{DocFetcher, RawDocStream, RAW_PAGE_MAX_BYTES, RAW_PAGE_MAX_DOCS};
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
    NeedAccessMask(sagax::AccessMaskRequest),
    Yield,
    Done,
}

fn map_step(step: Step) -> Result<StreamDriveStep> {
    Ok(match step {
        Step::NeedPage(_) => StreamDriveStep::NeedPage,
        Step::NeedAccessMask(req) => StreamDriveStep::NeedAccessMask(req),
        Step::Yield => StreamDriveStep::Yield,
        Step::Done => StreamDriveStep::Done,
        Step::NeedKeys(_) | Step::Host(_) => {
            return Err(QueryError::execution(
                "unexpected NeedKeys/Host step in flat collection scan",
            ));
        }
        other => {
            return Err(QueryError::execution(format!(
                "unsupported sagax execution step: {other:?}"
            )));
        }
    })
}

fn step_run_with_page(
    run: &mut sagax::QueryRun,
    row_page: RowPage<'_>,
    pre_mask: Option<&[u64]>,
    sink: &mut JsonRowSink<'_>,
) -> Result<StreamDriveStep> {
    let input = match pre_mask {
        Some(mask) => ResumeInput::MaskedPage {
            page: row_page,
            mask,
        },
        None => ResumeInput::Page(row_page),
    };
    let step = run
        .resume(Some(input), WORK_BUDGET, sink)
        .map_err(|e| QueryError::execution(format!("sagax execution error: {e}")))?;
    map_step(step)
}

fn step_run_continue(
    run: &mut sagax::QueryRun,
    sink: &mut JsonRowSink<'_>,
) -> Result<StreamDriveStep> {
    let step = run
        .resume(None, WORK_BUDGET, sink)
        .map_err(|e| QueryError::execution(format!("sagax execution error: {e}")))?;
    map_step(step)
}

fn step_run_with_access_mask(
    run: &mut sagax::QueryRun,
    mask: &[u64],
    sink: &mut JsonRowSink<'_>,
) -> Result<StreamDriveStep> {
    let step = run
        .resume(Some(ResumeInput::AccessMask(mask)), WORK_BUDGET, sink)
        .map_err(|e| QueryError::execution(format!("sagax execution error: {e}")))?;
    map_step(step)
}

/// Maximum number of `(short_id, doc_id)` entries retained in memory for
/// `DocIdMode::LateResolve` reuse across pages, bounding memory on large sorts.
const MAX_LATE_DOC_ID_CACHE: usize = 4_096;

/// Execute `prep` over bounded pages pulled from `stream`, yielding between
/// pages and `Step::Yield` pauses and never holding `Workspace` across `.await`.
/// Returns `Ok(false)` if an unsupported `AccessPlan` variant requires Volcano fallback.
#[allow(clippy::too_many_arguments)]
async fn run_prepared_stream(
    prep: &KeptPlan,
    params: &[ScalarValue],
    stream: &mut dyn RawDocStream,
    doc_id_mode: DocIdMode,
    initial_page_docs: usize,
    expected_access_id_col: Option<u16>,
    mut access_session: Option<Box<dyn acp::ReadAccessSession>>,
    late_doc_id_cache: &mut rapidhash::RapidHashMap<u64, String>,
    sink: &mut JsonRowSink<'_>,
) -> Result<bool> {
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

    // Fail closed (`AccessGateMode::Filter`) when no `ReadAccessSession` is bound:
    // ungated plans contain no `AccessGate` operator and ignore the mode, while any
    // accidentally gated plan without a session hits `Step::NeedAccessMask` and errors.
    let (access_mode, pre_bitset) = match access_session.as_mut() {
        Some(session) => match plan_session(session.as_mut()).await? {
            acp::AccessPlan::AllowAll => (AccessGateMode::AllowAll, None),
            acp::AccessPlan::DenyAll => (AccessGateMode::DenyAll, None),
            acp::AccessPlan::ShortIdBitset(mask) => (AccessGateMode::Filter, Some(mask)),
            acp::AccessPlan::FilterPages => (AccessGateMode::Filter, None),
            _ => return Ok(false),
        },
        None => (AccessGateMode::Filter, None),
    };

    let mut run = with_thread_workspace(|ws| prep.start_in_workspace(ws, param_refs))
        .map_err(|e| QueryError::execution(format!("sagax start error: {e}")))?;
    run.set_access_mode(access_mode)
        .map_err(|e| QueryError::execution(format!("sagax access mode error: {e}")))?;

    let mut page_id: u64 = 0;
    let mut page_doc_cap = initial_page_docs.clamp(1, RAW_PAGE_MAX_DOCS);
    let mut eof = false;
    let mut pre_mask_buf: Vec<u64> = Vec::new();
    let mut short_id_buf: Vec<u64> = Vec::new();
    let mut access_mask_buf: Vec<u64> = Vec::new();
    let mut next_step = step_run_continue(&mut run, sink);
    'outer: loop {
        match next_step {
            Ok(StreamDriveStep::Done) => break,
            Ok(StreamDriveStep::Yield) => {
                workers::yield_now().await;
                next_step = step_run_continue(&mut run, sink);
            }
            Ok(StreamDriveStep::NeedAccessMask(_)) => {
                next_step = Err(QueryError::execution(
                    "AccessGate requested mask before any page was delivered",
                ));
                break;
            }
            Ok(StreamDriveStep::NeedPage) => {
                let want_docs = page_doc_cap;
                page_doc_cap = page_doc_cap.saturating_mul(2).min(RAW_PAGE_MAX_DOCS);
                let current_page = if eof {
                    Vec::new()
                } else {
                    match stream.next_page(want_docs, RAW_PAGE_MAX_BYTES).await {
                        Ok(p) => {
                            if p.is_empty() {
                                eof = true;
                            } else {
                                workers::yield_now().await;
                            }
                            p
                        }
                        Err(err) => {
                            next_step = Err(err);
                            break;
                        }
                    }
                };
                page_id = page_id.saturating_add(1);
                let pre_mask = if let Some(ref bitset) = pre_bitset {
                    short_id_buf.clear();
                    short_id_buf.extend(current_page.iter().map(|e| e.short_id));
                    pre_mask_buf.resize(acp::words_for(short_id_buf.len()), 0);
                    pre_mask_buf.fill(0);
                    bitset.mask_short_ids(&short_id_buf, &mut pre_mask_buf);
                    Some(pre_mask_buf.as_slice())
                } else {
                    None
                };
                // Build `entries` ONCE per fetched page so `RowPage::entries.as_ptr()` stays
                // identical across every `Step::Yield` pause within this page (sagax Contract P).
                let entries: Vec<RowEntry<'_>> = current_page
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
                let row_page = RowPage {
                    page_id,
                    entries: &entries,
                };
                next_step = step_run_with_page(&mut run, row_page, pre_mask, sink);
                loop {
                    match next_step {
                        Ok(StreamDriveStep::Done) => break 'outer,
                        Ok(StreamDriveStep::NeedPage) => continue 'outer,
                        Ok(StreamDriveStep::Yield) => {
                            workers::yield_now().await;
                            if !entries.is_empty() {
                                next_step = step_run_with_page(&mut run, row_page, pre_mask, sink);
                            } else {
                                next_step = step_run_continue(&mut run, sink);
                            }
                        }
                        Ok(StreamDriveStep::NeedAccessMask(req)) => {
                            let Some(session) = access_session.as_mut() else {
                                next_step = Err(QueryError::execution(
                                    "AccessGate requested mask without active ReadAccessSession",
                                ));
                                break 'outer;
                            };
                            if expected_access_id_col != Some(req.id_col) {
                                next_step = Err(QueryError::execution(format!(
                                    "AccessGate mask request id_col ({}) does not match expected metadata column ({:?})",
                                    req.id_col, expected_access_id_col
                                )));
                                break 'outer;
                            }
                            let pending = run.pending_access_ids();
                            if pending.len() != req.row_count {
                                next_step = Err(QueryError::execution(format!(
                                    "AccessGate mask request row_count ({}) does not match pending_access_ids ({})",
                                    req.row_count,
                                    pending.len()
                                )));
                                break 'outer;
                            }
                            short_id_buf.clear();
                            short_id_buf.extend_from_slice(pending);
                            let resolved_doc_ids = if session.requires_doc_ids() {
                                if matches!(doc_id_mode, DocIdMode::Eager) {
                                    let mut by_short =
                                        rapidhash::RapidHashMap::with_capacity_and_hasher(
                                            current_page.len(),
                                            rapidhash::fast::RandomState::default(),
                                        );
                                    for entry in &current_page {
                                        if let Some(ref id) = entry.doc_id {
                                            by_short.insert(entry.short_id, id.as_str());
                                        }
                                    }
                                    short_id_buf
                                        .iter()
                                        .map(|sid| by_short.get(sid).map(|s| (*s).to_owned()))
                                        .collect()
                                } else {
                                    match stream.resolve_doc_ids(&short_id_buf).await {
                                        Ok(ids) => ids,
                                        Err(err) => {
                                            next_step = Err(err);
                                            break 'outer;
                                        }
                                    }
                                }
                            } else {
                                Vec::new()
                            };
                            let candidates: Vec<acp::AccessCandidate<'_>> = short_id_buf
                                .iter()
                                .enumerate()
                                .map(|(i, &short_id)| acp::AccessCandidate {
                                    short_id,
                                    doc_id: resolved_doc_ids.get(i).and_then(Option::as_deref),
                                })
                                .collect();
                            access_mask_buf.resize(acp::words_for(candidates.len()), 0);
                            access_mask_buf.fill(0);
                            if let Err(err) = session
                                .evaluate_mask(&candidates, &mut access_mask_buf)
                                .await
                                .map_err(map_read_access_error)
                            {
                                next_step = Err(err);
                                break 'outer;
                            }
                            // Avoid double `systemstore` lookups under `DocIdMode::LateResolve`:
                            // retain the resolved `_docID` strings for surviving rows only.
                            if matches!(doc_id_mode, DocIdMode::LateResolve { .. })
                                && !resolved_doc_ids.is_empty()
                                && late_doc_id_cache.len() < MAX_LATE_DOC_ID_CACHE
                            {
                                for (i, (&sid, doc_opt)) in
                                    short_id_buf.iter().zip(resolved_doc_ids).enumerate()
                                {
                                    if acp::get_bit(&access_mask_buf, i) {
                                        if let Some(doc_id) = doc_opt {
                                            late_doc_id_cache.insert(sid, doc_id);
                                            if late_doc_id_cache.len() >= MAX_LATE_DOC_ID_CACHE {
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            next_step = step_run_with_access_mask(&mut run, &access_mask_buf, sink);
                        }
                        Err(err) => {
                            next_step = Err(err);
                            break 'outer;
                        }
                    }
                }
            }
            Err(err) => {
                next_step = Err(err);
                break;
            }
        }
    }

    with_thread_workspace(|ws| {
        run.recycle_into(ws);
    });
    next_step.map(|_| true)
}

/// Evaluate a filter-only prepared query plan against a single raw `DFV\x01` document slice
/// without allocating a full `Document`. Useful for P2P / subscription event gating.
///
/// Refuses collections under an access policy or bound `policy_cid`, plans touching any
/// policied collection, and plans targeting a different collection binding (use
/// `sagax::KeptPlan::eval_single_doc_with_access` directly when explicit access gating is needed).
pub fn eval_single_doc_raw(
    runtime: &SagaxRuntime,
    collection: &std::sync::Arc<CollectionVersion>,
    plan_bytes: &[u8],
    params: &[ScalarValue],
    raw_bytes: &[u8],
    doc_id: Option<&[u8]>,
) -> Result<bool> {
    if collection.policy.is_some() || collection.policy_cid.is_some() {
        return Err(QueryError::execution(
            "eval_single_doc_raw refused on policied collection without explicit access gating",
        ));
    }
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
        let binding = runtime.binding(collection)?;
        let spec = sagax::decode_plan(plan_bytes).map_err(|e| {
            QueryError::execution(format!("sagax single-doc plan decode error: {e}"))
        })?;
        let snap = runtime.bindings.load();
        if super::sharing::plan_touches_policied_collection(&spec.root, &snap) {
            return Err(QueryError::execution(
                "eval_single_doc_raw refused: plan touches a policied collection",
            ));
        }
        if !super::sharing::plan_targets_only_collection(&spec.root, binding.id) {
            return Err(QueryError::execution(
                "eval_single_doc_raw refused: plan does not exclusively target the supplied collection",
            ));
        }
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
///
/// Refuses collections under an access policy or bound `policy_cid` because the emitted
/// `Filter(Scan)` shape carries no `AccessGate`.
pub fn compile_collection_filter(
    runtime: &SagaxRuntime,
    collection: &std::sync::Arc<CollectionVersion>,
    field_names: &[&str],
    pred: sagax::Expr,
    param_types: Vec<sagax::DataType>,
) -> Result<Vec<u8>> {
    if collection.policy.is_some() || collection.policy_cid.is_some() {
        return Err(QueryError::execution(
            "compile_collection_filter refused on policied collection without AccessGate",
        ));
    }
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

/// Execute `lowered` against `fetcher` using bounded streaming pages.
/// Returns `Ok(None)` when `fetcher` does not support raw zero-copy scanning
/// (e.g., lens-migrated collection, owed index, or mock test fetcher).
pub(crate) async fn execute_lowered(
    lowered: &LoweredQuery,
    fetcher: &dyn DocFetcher,
    access: Option<QueryAccessContext>,
) -> Result<Option<JsonValue>> {
    // Symmetric guard: a policied plan must always carry a `QueryAccessContext`
    // and an expected `AccessGate` metadata column, and an ungated plan must
    // never execute against a policied context.
    if lowered.has_access_gate != access.is_some()
        || lowered.has_access_gate != lowered.access_gate_id_col.is_some()
    {
        return Ok(None);
    }
    // Strict-mode queries with a `LIMIT` must short-circuit access evaluation once
    // enough readable rows are produced (matching Volcano's row-by-row order instead
    // of faulting on later rows in a candidate page).
    if lowered.has_limit
        && access
            .as_ref()
            .is_some_and(|ctx| ctx.scope.strict && !ctx.is_bypass())
    {
        return Ok(None);
    }
    let allow_limit_pushdown =
        !lowered.has_access_gate || access.as_ref().is_some_and(QueryAccessContext::is_bypass);
    let need_eager_doc_id = matches!(lowered.doc_id_mode, DocIdMode::Eager);

    let mut stream = if let Some(ref ip) = lowered.index_scan {
        let limit_hint = allow_limit_pushdown.then_some(ip.limit_hint).flatten();
        let Some(s) = fetcher
            .open_raw_index_stream(
                &lowered.collection_name,
                &lowered.version_id,
                &ip.params,
                lowered.show_deleted,
                need_eager_doc_id,
                limit_hint,
            )
            .await?
        else {
            return Ok(None);
        };
        s
    } else {
        let limit_hint = allow_limit_pushdown
            .then_some(lowered.raw_scan_limit_hint)
            .flatten();
        let Some(s) = fetcher
            .open_raw_collection_stream(
                &lowered.collection_name,
                &lowered.version_id,
                lowered.show_deleted,
                need_eager_doc_id,
                limit_hint,
            )
            .await?
        else {
            return Ok(None);
        };
        s
    };

    let scan_limit_hint = lowered
        .index_scan
        .as_ref()
        .and_then(|ip| ip.limit_hint)
        .or(lowered.raw_scan_limit_hint);
    // Unfiltered scans with no LIMIT (including unfiltered index-ordered full scans)
    // benefit from a single sequential visibility pass.
    let full_scan_hint = !lowered.has_filter && scan_limit_hint.is_none();
    let access_session = match access {
        Some(ctx) => {
            let Some(session) = ctx.open_session(stream.as_ref(), full_scan_hint) else {
                let _ = stream.close().await;
                return Ok(None);
            };
            Some(session)
        }
        None => None,
    };
    // For `LIMIT`/`OFFSET` scans without a selective `WHERE`, start with a tight
    // page sized to the requested limit (growing exponentially up to `RAW_PAGE_MAX_DOCS`)
    // so ACP evaluation doesn't overshoot by a full 256-doc page on `LIMIT 20`.
    let initial_page_docs = if lowered.has_access_gate && !allow_limit_pushdown {
        scan_limit_hint
            .map(|hint| hint.clamp(16, RAW_PAGE_MAX_DOCS))
            .unwrap_or(RAW_PAGE_MAX_DOCS)
    } else {
        RAW_PAGE_MAX_DOCS
    };

    let mut late_doc_id_cache =
        rapidhash::RapidHashMap::with_hasher(rapidhash::fast::RandomState::default());
    let mut sink = JsonRowSink::new(&lowered.output, lowered.doc_id_mode);
    match run_prepared_stream(
        &lowered.prepared,
        &lowered.params,
        stream.as_mut(),
        lowered.doc_id_mode,
        initial_page_docs,
        lowered.access_gate_id_col,
        access_session,
        &mut late_doc_id_cache,
        &mut sink,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            let _ = stream.close().await;
            return Ok(None);
        }
        Err(err) => {
            let _ = stream.close().await;
            if matches!(err, QueryError::IndexScanOutgrown) {
                return Ok(None);
            }
            return Err(err);
        }
    }

    if let Some(value) = sink.non_finite {
        let _ = stream.close().await;
        return match lowered.output {
            OutputKind::TopLevelAggregate { .. }
            | OutputKind::Rows {
                aggregated: true, ..
            } => Ok(None),
            OutputKind::Rows { .. } => Err(crate::json_convert::non_finite(value)),
        };
    }

    let result = match &lowered.output {
        OutputKind::TopLevelAggregate { empty_zero, .. } => {
            if let Some(val) = sink.top_agg_value {
                Ok(Some(val))
            } else if *empty_zero {
                Ok(Some(JsonValue::Number(0.into())))
            } else {
                Ok(Some(JsonValue::Null))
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
                        let missing: Vec<u64> = chunk
                            .iter()
                            .copied()
                            .filter(|sid| !late_doc_id_cache.contains_key(sid))
                            .collect();
                        let chunk_resolved = if !missing.is_empty() {
                            let resolved = match stream.resolve_doc_ids(&missing).await {
                                Ok(r) => r,
                                Err(err) => {
                                    let _ = stream.close().await;
                                    return Err(err);
                                }
                            };
                            let mut map = rapidhash::RapidHashMap::with_capacity_and_hasher(
                                missing.len(),
                                rapidhash::fast::RandomState::default(),
                            );
                            for (sid, doc_opt) in missing.into_iter().zip(resolved) {
                                if let Some(doc_id) = doc_opt {
                                    map.insert(sid, doc_id);
                                }
                            }
                            map
                        } else {
                            rapidhash::RapidHashMap::with_hasher(
                                rapidhash::fast::RandomState::default(),
                            )
                        };
                        for (i, sid) in chunk.iter().enumerate() {
                            let Some(row_map) = sink.rows.get_mut(offset + i) else {
                                break;
                            };
                            let json_id = late_doc_id_cache
                                .get(sid)
                                .or_else(|| chunk_resolved.get(sid))
                                .cloned()
                                .map(JsonValue::String)
                                .unwrap_or(JsonValue::Null);
                            for key in &doc_id_keys {
                                row_map.insert((*key).to_owned(), json_id.clone());
                            }
                        }
                        offset += chunk.len();
                    }
                }
            }
            Ok(Some(JsonValue::Array(
                sink.rows.into_iter().map(JsonValue::Object).collect(),
            )))
        }
    };

    stream.close().await?;
    result
}

#[cfg(test)]
mod float_json_tests {
    use std::sync::Arc;

    use schema::{CType, CollectionVersion, FieldDescription, FieldKind, PolicyDescription};

    use super::{
        compile_collection_filter, eval_single_doc_raw, f64_to_defradb_json, ColumnRender,
    };
    use crate::sagax_bridge::{SagaxConfig, SagaxRuntime};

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

    #[test]
    fn single_doc_raw_refuses_policied_policy_cid_and_mismatched_collection_plans() {
        let rt = SagaxRuntime::new(SagaxConfig::default()).unwrap();
        let plain = Arc::new(CollectionVersion::new(
            "Public",
            "v0",
            "col0",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), CType::LwwRegister),
            ],
        ));
        let other_plain = Arc::new(CollectionVersion::new(
            "OtherPublic",
            "v3",
            "col3",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), CType::LwwRegister),
            ],
        ));
        let mut inline_policied = CollectionVersion::new(
            "Private",
            "v1",
            "col1",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), CType::LwwRegister),
            ],
        );
        inline_policied.policy = Some(PolicyDescription::new("pol1", "private"));
        let inline_policied = Arc::new(inline_policied);

        let mut cid_only = CollectionVersion::new(
            "Pending",
            "v2",
            "col2",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), CType::LwwRegister),
            ],
        );
        cid_only.policy_cid = Some("bafy-pending".to_owned());
        let cid_only = Arc::new(cid_only);

        let plain_binding = rt.binding(&plain).unwrap();
        let other_binding = rt.binding(&other_plain).unwrap();
        let policied_binding = rt.binding(&inline_policied).unwrap();
        let (p_age, _) = plain_binding.field("age").unwrap();
        let (o_age, _) = other_binding.field("age").unwrap();
        let (pol_age, _) = policied_binding.field("age").unwrap();

        let encode_scan = |col_id, fid| {
            let spec = sagax::PlanSpec {
                param_types: vec![],
                root: sagax::PlanNode::Scan {
                    collection: col_id,
                    projection: vec![fid],
                    reverse: false,
                    include_meta: false,
                },
            };
            let mut out = Vec::new();
            sagax::encode_plan(&spec, &mut out).unwrap();
            out
        };
        let plain_plan = encode_scan(plain_binding.id, p_age);
        let other_plan = encode_scan(other_binding.id, o_age);
        let policied_plan = encode_scan(policied_binding.id, pol_age);

        // 1. Direct collection policy / policy_cid guard refuses valid encoded plans.
        for col in [&inline_policied, &cid_only] {
            assert!(eval_single_doc_raw(&rt, col, &plain_plan, &[], &[], None).is_err());
            assert!(
                compile_collection_filter(&rt, col, &["age"], sagax::Expr::Column(0), vec![])
                    .is_err()
            );
        }
        // 2. Unpolicied collection argument paired with a policied plan must be refused.
        assert!(eval_single_doc_raw(&rt, &plain, &policied_plan, &[], &[], None).is_err());
        // 3. Unpolicied collection argument paired with a plan for another collection must be refused.
        assert!(eval_single_doc_raw(&rt, &plain, &other_plan, &[], &[], None).is_err());
    }
}
