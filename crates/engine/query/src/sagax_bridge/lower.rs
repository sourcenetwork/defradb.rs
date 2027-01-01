//! Lowering DefraDB [`Select`] queries to canonical `sagax` [`PlanNode`] IR.

use std::sync::Arc;

use quick_lower::*;
use sagax::{
    encode_plan, AggSpec, AggregateKind, BinaryOp, DataType, Expr, FieldId, KeptPlan, NullOrder,
    PlanNode, PlanSpec, ScalarValue, SortDir, SortKeySpec, UnaryOp,
};
use schema::{CType, CollectionVersion, FieldKind, IndexDescription, ScalarKind};

use crate::error::Result;
use crate::mapper::{AggregateType, Filter, FilterOp, OrderDirection, Requestable, Select};
use crate::planner::index_selection::{
    can_be_ordered_by_filtered_index, can_be_ordered_by_index, filter_to_index_scan,
    or_filter_to_index_scan, prefer_ordered_sibling, select_best_index, IndexEstimates,
    IndexScanParams, IndexScanType,
};

use super::binding::CollectionBinding;
use super::dialect::json_to_sagax_param;
use super::SagaxRuntime;

/// How `_docID` is materialized for a lowered query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DocIdMode {
    /// `_docID` is not referenced by projection, filter, sort, or groupBy.
    None,
    /// `_docID` is only projected; resolved in one batch for surviving short IDs.
    LateResolve { short_id_col: usize },
    /// `_docID` is used in filter, sort, or groupBy and must be decoded eagerly.
    Eager,
}

/// Projected fields and aggregate results have separate JSON number spellings.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ColumnRender {
    Projection { is_float32: bool },
    Aggregate(AggregateType),
}

/// Strategy for rendering an output column of a row query.
#[derive(Clone, Debug)]
pub(crate) enum OutputFieldKind {
    /// Read emitted column `col_idx` directly from `DataChunk`.
    Col {
        col_idx: usize,
        render: ColumnRender,
    },
    /// Resolved late `_docID` (by looking up `short_id_col` after execution).
    LateDocId,
    /// Eagerly projected `_docID` stored as `Bytes` UTF-8 column in `DataChunk`.
    EagerDocId { col_idx: usize },
    /// Constant `_deleted` boolean (when `!show_deleted`, always `false`).
    ConstBool(bool),
    /// Constant `__typename` string.
    TypeName(String),
}

/// Projected output column specification.
#[derive(Clone, Debug)]
pub(crate) struct OutputField {
    pub(crate) key: String,
    pub(crate) kind: OutputFieldKind,
}

/// Final JSON output shape produced by execution.
#[derive(Clone, Debug)]
pub(crate) enum OutputKind {
    /// Regular `Select` or `GroupBy` returning `JsonValue::Array`.
    Rows {
        fields: Vec<OutputField>,
        /// Whether a group aggregate feeds a column, so a non-finite result is left to the
        /// existing engine.
        aggregated: bool,
    },
    /// Top-level scalar aggregate (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`).
    TopLevelAggregate {
        agg_type: AggregateType,
        /// `true` for numeric SUM/AVG where DefraDB returns integer `0` on empty set.
        empty_zero: bool,
    },
}

/// Optional index pre-filter / pre-order plan.
#[derive(Clone, Debug)]
pub(crate) struct IndexPlan {
    pub(crate) params: IndexScanParams,
    pub(crate) limit_hint: Option<usize>,
}

/// Lowered & prepared `sagax` execution artifact ready to run against `DocFetcher`.
pub(crate) struct LoweredQuery {
    pub(crate) collection_name: String,
    pub(crate) version_id: String,
    pub(crate) plan_bytes: Vec<u8>,
    pub(crate) prepared: Arc<KeptPlan>,
    pub(crate) params: Vec<ScalarValue>,
    pub(crate) doc_id_mode: DocIdMode,
    pub(crate) output: OutputKind,
    pub(crate) index_scan: Option<IndexPlan>,
    pub(crate) raw_scan_limit_hint: Option<usize>,
    pub(crate) show_deleted: bool,
    pub(crate) has_filter: bool,
    pub(crate) has_limit: bool,
    pub(crate) has_access_gate: bool,
    pub(crate) access_gate_id_col: Option<u16>,
}

mod quick_lower {
    use super::*;

    /// Scan builder mapping referenced DefraDB field names to dense `Scan` projection slots.
    pub(super) struct ScanColumns<'a> {
        pub(super) binding: &'a CollectionBinding,
        pub(super) collection: &'a CollectionVersion,
        pub(super) field_ids: Vec<FieldId>,
        pub(super) field_types: Vec<DataType>,
        pub(super) is_float32: Vec<bool>,
        pub(super) names: Vec<String>,
        pub(super) need_doc_id_in_pipeline: bool,
        pub(super) need_doc_id_late: bool,
        pub(super) need_deleted_col: bool,
        pub(super) need_short_id_in_pipeline: bool,
    }

    impl<'a> ScanColumns<'a> {
        pub(super) fn new(
            binding: &'a CollectionBinding,
            collection: &'a CollectionVersion,
        ) -> Self {
            Self {
                binding,
                collection,
                field_ids: Vec::new(),
                field_types: Vec::new(),
                is_float32: Vec::new(),
                names: Vec::new(),
                need_doc_id_in_pipeline: false,
                need_doc_id_late: false,
                need_deleted_col: false,
                need_short_id_in_pipeline: collection.policy.is_some(),
            }
        }

        /// The scan slot of a field the query filters, sorts, groups or aggregates on, `None`
        /// for one a plan cannot compare.
        pub(super) fn add_compared(&mut self, name: &str) -> Option<(u16, DataType, bool)> {
            self.binding.compared_field(name)?;
            self.add_returned(name)
        }

        /// The scan slot of a field the query only returns.
        pub(super) fn add_returned(&mut self, name: &str) -> Option<(u16, DataType, bool)> {
            if let Some(pos) = self.names.iter().position(|n| n == name) {
                return Some((
                    pos as u16,
                    self.field_types[pos].clone(),
                    self.is_float32[pos],
                ));
            }
            let (fid, dt) = self.binding.field(name)?;
            let is_f32 = self
                .collection
                .fields
                .iter()
                .find(|f| f.name == name)
                .is_some_and(|f| {
                    matches!(
                        f.kind,
                        FieldKind::Scalar(ScalarKind::Float32 | ScalarKind::NillableFloat32)
                    )
                });
            let slot = self.field_ids.len() as u16;
            self.field_ids.push(fid);
            self.field_types.push(dt.clone());
            self.is_float32.push(is_f32);
            self.names.push(name.to_owned());
            Some((slot, dt, is_f32))
        }

        pub(super) fn include_meta(&self) -> bool {
            self.need_doc_id_in_pipeline
                || self.need_doc_id_late
                || self.need_deleted_col
                || self.need_short_id_in_pipeline
        }

        pub(super) fn doc_id_col(&self) -> u16 {
            Self::META_DOC_ID
        }

        pub(super) fn deleted_col(&self) -> u16 {
            Self::META_DELETED
        }

        pub(super) fn version_col(&self) -> u16 {
            Self::META_VERSION
        }

        pub(super) const META_DOC_ID: u16 = u16::MAX - 2;
        pub(super) const META_DELETED: u16 = u16::MAX - 1;
        pub(super) const META_VERSION: u16 = u16::MAX;

        pub(super) fn remap_expr(expr: &mut Expr, base: u16) {
            match expr {
                Expr::Column(c) => {
                    if *c == Self::META_DOC_ID {
                        *c = base;
                    } else if *c == Self::META_DELETED {
                        *c = base + 1;
                    } else if *c == Self::META_VERSION {
                        *c = base + 2;
                    }
                }
                Expr::Binary { left, right, .. } => {
                    Self::remap_expr(left, base);
                    Self::remap_expr(right, base);
                }
                Expr::Unary { expr, .. }
                | Expr::InList { expr, .. }
                | Expr::Like { expr, .. }
                | Expr::Cast { expr, .. }
                | Expr::JsonPath { expr, .. }
                | Expr::JsonHasKey { expr, .. }
                | Expr::JsonContains { expr, .. }
                | Expr::JsonContainedIn { expr, .. }
                | Expr::TimeBucket { expr, .. }
                | Expr::ListAgg { expr, .. } => Self::remap_expr(expr, base),
                Expr::Call { args, .. } => {
                    for a in args {
                        Self::remap_expr(a, base);
                    }
                }
                Expr::Case {
                    when_then,
                    else_expr,
                } => {
                    for (w, t) in when_then {
                        Self::remap_expr(w, base);
                        Self::remap_expr(t, base);
                    }
                    Self::remap_expr(else_expr, base);
                }
                Expr::ListPred {
                    list_expr,
                    item_pred,
                    ..
                } => {
                    Self::remap_expr(list_expr, base);
                    Self::remap_expr(item_pred, base);
                }
                Expr::Distance { left, right, .. } => {
                    Self::remap_expr(left, base);
                    Self::remap_expr(right, base);
                }
                Expr::TupleCmp { left, right, .. } => {
                    for e in left.iter_mut().chain(right.iter_mut()) {
                        Self::remap_expr(e, base);
                    }
                }
                Expr::Param(_) | Expr::Null(_) => {}
            }
        }

        pub(super) fn doc_id_mode(&self) -> DocIdMode {
            if self.need_doc_id_in_pipeline {
                DocIdMode::Eager
            } else if self.need_doc_id_late {
                DocIdMode::LateResolve {
                    short_id_col: self.version_col() as usize,
                }
            } else {
                DocIdMode::None
            }
        }
    }

    pub(super) struct ParamBag {
        pub(super) types: Vec<DataType>,
        pub(super) values: Vec<ScalarValue>,
    }

    impl ParamBag {
        pub(super) fn new() -> Self {
            Self {
                types: Vec::new(),
                values: Vec::new(),
            }
        }

        pub(super) fn push(&mut self, dt: DataType, val: ScalarValue) -> u16 {
            let slot = self.values.len() as u16;
            self.types.push(dt);
            self.values.push(val);
            slot
        }
    }

    /// Recursive lowering state tracking predicate expressions and literals.
    pub(super) fn lower_filter_expr(
        filter: &Filter,
        cols: &mut ScanColumns<'_>,
        params: &mut ParamBag,
    ) -> Option<Expr> {
        let mut conj: Vec<Expr> = Vec::new();
        for (key, val) in filter.conditions() {
            if key == "_and" {
                let arr = val.as_array()?;
                for item in arr {
                    let obj = item.as_object()?;
                    let sub = Filter::from_conditions(obj.clone());
                    let expr = lower_filter_expr(&sub, cols, params)?;
                    conj.push(expr);
                }
            } else if key == "_or" {
                let arr = val.as_array()?;
                if arr.is_empty() {
                    let p = params.push(DataType::Bool, ScalarValue::Bool(false));
                    conj.push(Expr::Param(p));
                    continue;
                }
                let mut acc: Option<Expr> = None;
                for item in arr {
                    let obj = item.as_object()?;
                    let sub = Filter::from_conditions(obj.clone());
                    let expr = lower_filter_expr(&sub, cols, params)?;
                    acc = Some(match acc {
                        None => expr,
                        Some(prev) => Expr::Binary {
                            op: BinaryOp::Or,
                            left: Box::new(prev),
                            right: Box::new(expr),
                        },
                    });
                }
                if let Some(expr) = acc {
                    conj.push(expr);
                }
            } else if key == "_not" {
                let obj = val.as_object()?;
                let sub = Filter::from_conditions(obj.clone());
                let inner = lower_filter_expr(&sub, cols, params)?;
                // DefraDB two-valued `_not`: a true child gives false, a false or Null child gives true.
                let when_false = params.push(DataType::Bool, ScalarValue::Bool(false));
                let otherwise = params.push(DataType::Bool, ScalarValue::Bool(true));
                conj.push(Expr::Case {
                    when_then: vec![(inner, Expr::Param(when_false))],
                    else_expr: Box::new(Expr::Param(otherwise)),
                });
            } else if key.starts_with('_') && key != "_docID" {
                return None;
            } else {
                // Field operator map: `{ field: { _op: value, ... } }`
                let ops = val.as_object()?;
                for (op_name, lit) in ops {
                    let op = FilterOp::parse(op_name)?;
                    let pred = lower_field_op(key, op, lit, cols, params)?;
                    conj.push(pred);
                }
            }
        }

        if conj.is_empty() {
            let p = params.push(DataType::Bool, ScalarValue::Bool(true));
            return Some(Expr::Param(p));
        }

        let mut it = conj.into_iter();
        let first = it.next()?;
        Some(it.fold(first, |acc, next| Expr::Binary {
            op: BinaryOp::And,
            left: Box::new(acc),
            right: Box::new(next),
        }))
    }

    fn lower_field_op(
        field_name: &str,
        op: FilterOp,
        lit: &serde_json::Value,
        cols: &mut ScanColumns<'_>,
        params: &mut ParamBag,
    ) -> Option<Expr> {
        if matches!(
            op,
            FilterOp::Any
                | FilterOp::All
                | FilterOp::None
                | FilterOp::Contains
                | FilterOp::ContainedIn
                | FilterOp::HasKey
        ) {
            return None;
        }

        if field_name == "_docID" {
            cols.need_doc_id_in_pipeline = true;
            let col_idx = cols.doc_id_col();
            return lower_typed_op(col_idx, &DataType::Bytes, op, lit, params, true);
        }

        let (col_idx, dt, _) = cols.add_compared(field_name)?;
        lower_typed_op(col_idx, &dt, op, lit, params, false)
    }

    fn lower_typed_op(
        col_idx: u16,
        dt: &DataType,
        op: FilterOp,
        lit: &serde_json::Value,
        params: &mut ParamBag,
        is_bytes_doc_id: bool,
    ) -> Option<Expr> {
        let col_expr = Expr::Column(col_idx);

        // Null comparison rules matching DefraDB's `mapper/filter/eval/operators.rs`:
        // - `_eq: null` => IsNull
        // - `_neq: null` => IsNotNull
        // - `_gt: null` => IsNotNull
        // - `_geq: null` => true
        // - `_lt: null` => false
        // - `_leq: null` => IsNull
        if lit.is_null() {
            return match op {
                FilterOp::Eq | FilterOp::Lte => Some(Expr::Unary {
                    op: UnaryOp::IsNull,
                    expr: Box::new(col_expr),
                }),
                FilterOp::Ne | FilterOp::Gt => Some(Expr::Unary {
                    op: UnaryOp::IsNotNull,
                    expr: Box::new(col_expr),
                }),
                FilterOp::Gte => {
                    let p = params.push(DataType::Bool, ScalarValue::Bool(true));
                    Some(Expr::Param(p))
                }
                FilterOp::Lt => {
                    let p = params.push(DataType::Bool, ScalarValue::Bool(false));
                    Some(Expr::Param(p))
                }
                _ => None,
            };
        }

        if is_bytes_doc_id
            && matches!(
                op,
                FilterOp::Like | FilterOp::Nlike | FilterOp::Ilike | FilterOp::Nilike
            )
        {
            return None;
        }

        match op {
            FilterOp::Eq
            | FilterOp::Ne
            | FilterOp::Lt
            | FilterOp::Lte
            | FilterOp::Gt
            | FilterOp::Gte => {
                // Special case: DefraDB compares `Int` field against non-integral `f64`? Fall back cleanly.
                let param_val = json_to_sagax_param(lit, dt)?;
                let bin_op = match op {
                    FilterOp::Eq => BinaryOp::Eq,
                    FilterOp::Ne => BinaryOp::Ne,
                    FilterOp::Lt => BinaryOp::Lt,
                    FilterOp::Lte => BinaryOp::Le,
                    FilterOp::Gt => BinaryOp::Gt,
                    FilterOp::Gte => BinaryOp::Ge,
                    _ => return None,
                };
                let p_slot = params.push(dt.clone(), param_val);
                let cmp = Expr::Binary {
                    op: bin_op,
                    left: Box::new(col_expr.clone()),
                    right: Box::new(Expr::Param(p_slot)),
                };
                // `_neq` also matches a null column here, where SQL comparison would not.
                if op == FilterOp::Ne {
                    Some(Expr::Binary {
                        op: BinaryOp::Or,
                        left: Box::new(Expr::Unary {
                            op: UnaryOp::IsNull,
                            expr: Box::new(col_expr),
                        }),
                        right: Box::new(cmp),
                    })
                } else {
                    Some(cmp)
                }
            }
            FilterOp::In | FilterOp::Nin => {
                let arr = lit.as_array()?;
                let mut items = Vec::with_capacity(arr.len());
                let mut has_null = false;
                for elem in arr {
                    if elem.is_null() {
                        if matches!(op, FilterOp::Nin) {
                            return None;
                        }
                        has_null = true;
                    }
                    items.push(json_to_sagax_param(elem, dt)?);
                }
                if arr.is_empty() {
                    let p = params.push(
                        DataType::Bool,
                        ScalarValue::Bool(matches!(op, FilterOp::Nin)),
                    );
                    return Some(Expr::Param(p));
                }
                let list_ty = DataType::List(Box::new(dt.clone()));
                let p_slot = params.push(list_ty, ScalarValue::List(items));
                let in_expr = Expr::InList {
                    expr: Box::new(col_expr.clone()),
                    list_param: p_slot,
                };
                match (op, has_null) {
                    (FilterOp::In, true) => Some(Expr::Binary {
                        op: BinaryOp::Or,
                        left: Box::new(Expr::Unary {
                            op: UnaryOp::IsNull,
                            expr: Box::new(col_expr),
                        }),
                        right: Box::new(in_expr),
                    }),
                    (FilterOp::In, false) => Some(in_expr),
                    (FilterOp::Nin, true) => Some(Expr::Binary {
                        op: BinaryOp::And,
                        left: Box::new(Expr::Unary {
                            op: UnaryOp::IsNotNull,
                            expr: Box::new(col_expr),
                        }),
                        right: Box::new(Expr::Unary {
                            op: UnaryOp::Not,
                            expr: Box::new(in_expr),
                        }),
                    }),
                    (FilterOp::Nin, false) => Some(Expr::Binary {
                        op: BinaryOp::Or,
                        left: Box::new(Expr::Unary {
                            op: UnaryOp::IsNull,
                            expr: Box::new(col_expr),
                        }),
                        right: Box::new(Expr::Unary {
                            op: UnaryOp::Not,
                            expr: Box::new(in_expr),
                        }),
                    }),
                    _ => None,
                }
            }
            FilterOp::Like | FilterOp::Nlike | FilterOp::Ilike | FilterOp::Nilike => {
                if *dt != DataType::String {
                    return None;
                }
                let pat = lit.as_str()?;
                if pat.contains('_') {
                    return None;
                }
                let case_insensitive = matches!(op, FilterOp::Ilike | FilterOp::Nilike);
                let negated = matches!(op, FilterOp::Nlike | FilterOp::Nilike);
                let p_slot = params.push(DataType::String, ScalarValue::String(pat.to_owned()));
                let like_expr = Expr::Like {
                    expr: Box::new(col_expr.clone()),
                    pattern_param: p_slot,
                    case_insensitive,
                };
                if negated {
                    // `_nlike` / `_nilike`: null passes in DefraDB (cf. `ScanValueFilter::matches_value`)
                    Some(Expr::Binary {
                        op: BinaryOp::Or,
                        left: Box::new(Expr::Unary {
                            op: UnaryOp::IsNull,
                            expr: Box::new(col_expr),
                        }),
                        right: Box::new(Expr::Unary {
                            op: UnaryOp::Not,
                            expr: Box::new(like_expr),
                        }),
                    })
                } else {
                    Some(like_expr)
                }
            }
            _ => None,
        }
    }
}

/// Lower `select` against `collection` on the shared `runtime` engine.
/// Returns `Ok(None)` cleanly whenever any feature requires Volcano planner/execution.
pub(crate) fn lower_select(
    select: &Select,
    collection: &Arc<CollectionVersion>,
    runtime: &SagaxRuntime,
    supports_index_queries: bool,
) -> Result<Option<LoweredQuery>> {
    // Bail out immediately on features reserved for Volcano.
    if !super::is_sagax_eligible_collection(collection)
        || select.is_encrypted
        || select.is_cursor
        || select.cursor_params.is_some()
        || select.cid.is_some()
        || select.doc_ids.is_some()
        || (!select.show_deleted
            && crate::plan::ScanNode::point_id_for(None, select.filter.as_ref()).is_some())
        || select.depth.is_some()
        || select.arrival_collection.is_some()
        || select.json_field.is_some()
        || select.fields.is_empty()
        || select.limit.as_ref().is_some_and(|l| l.limit == Some(0))
        || collection.fields.iter().any(|field| {
            matches!(field.crdt_type, CType::Custom(_))
                || matches!(
                    field.kind,
                    FieldKind::Scalar(ScalarKind::Blob | ScalarKind::NillableBlob)
                )
        })
    {
        return Ok(None);
    }

    if !matches!(select.selection_type, crate::mapper::SelectionType::Object) {
        return Ok(None);
    }

    // Reject nested selects (`_group { ... }` or relations), similarity, and full-text queries.
    if select.fields.iter().any(|r| {
        matches!(
            r,
            Requestable::Select(_) | Requestable::Similarity(_) | Requestable::FullTextSearch(_)
        )
    }) {
        return Ok(None);
    }

    let binding = runtime.binding(collection)?;
    let binding = &*binding;

    let is_top_level_aggregate = select
        .fields
        .iter()
        .all(|f| matches!(f, Requestable::Aggregate(_)))
        && select.fields.iter().all(|f| {
            if let Requestable::Aggregate(agg) = f {
                agg.targets
                    .iter()
                    .all(|t| t.host_name == select.collection_name)
            } else {
                true
            }
        });

    if is_top_level_aggregate {
        return lower_top_level_aggregate(
            select,
            collection,
            runtime,
            binding,
            supports_index_queries,
        );
    }

    if let Some(ref group_by) = select.group_by {
        return lower_group_by(
            select,
            group_by,
            collection,
            runtime,
            binding,
            supports_index_queries,
        );
    }

    lower_flat_select(select, collection, runtime, binding, supports_index_queries)
}

fn lower_top_level_aggregate(
    select: &Select,
    collection: &CollectionVersion,
    runtime: &SagaxRuntime,
    binding: &CollectionBinding,
    supports_index_queries: bool,
) -> Result<Option<LoweredQuery>> {
    if select.fields.len() != 1 {
        return Ok(None);
    }
    let Requestable::Aggregate(agg) = &select.fields[0] else {
        return Ok(None);
    };
    if agg.filter.is_some() || agg.targets.len() != 1 {
        return Ok(None);
    }
    let target = &agg.targets[0];
    if target.limit.is_some() || target.order.is_some() || target.group_by.is_some() {
        return Ok(None);
    }
    if target
        .filter
        .as_ref()
        .is_some_and(Filter::has_relation_filters)
    {
        return Ok(None);
    }
    if !select.show_deleted
        && target
            .filter
            .as_ref()
            .is_some_and(|f| crate::plan::ScanNode::point_id_for(None, Some(f)).is_some())
    {
        return Ok(None);
    }

    let mut cols = ScanColumns::new(binding, collection);
    let mut params = ParamBag::new();

    let agg_kind = match agg.aggregate_type {
        AggregateType::Count => AggregateKind::Count,
        AggregateType::Sum => AggregateKind::Sum,
        AggregateType::Average => AggregateKind::Avg,
        AggregateType::Min => AggregateKind::Min,
        AggregateType::Max => AggregateKind::Max,
    };

    let mut agg_expr = match (agg.aggregate_type, target.field_name.as_deref()) {
        (AggregateType::Count, _) => None,
        (_, Some(field_name)) => {
            let Some((col_idx, dt, is_f32)) = cols.add_compared(field_name) else {
                return Ok(None);
            };
            if is_f32 && matches!(agg_kind, AggregateKind::Sum | AggregateKind::Avg) {
                return Ok(None);
            }
            match dt {
                DataType::Int64 => {}
                DataType::Float64
                    if matches!(agg_kind, AggregateKind::Min | AggregateKind::Max) =>
                {
                    return Ok(None);
                }
                DataType::Float64 => {}
                _ => return Ok(None),
            }
            Some(Expr::Column(col_idx))
        }
        (_, None) => return Ok(None),
    };

    let mut pred_expr = if let Some(ref tf) = target.filter {
        let Some(expr) = lower_filter_expr(tf, &mut cols, &mut params) else {
            return Ok(None);
        };
        Some(expr)
    } else {
        None
    };

    let meta_base = cols.field_ids.len() as u16;
    if let Some(ref mut e) = agg_expr {
        ScanColumns::remap_expr(e, meta_base);
    }
    if let Some(ref mut p) = pred_expr {
        ScanColumns::remap_expr(p, meta_base);
    }

    let mut index_plan = None;
    if supports_index_queries && !select.show_deleted && !collection.indexes.is_empty() {
        if let Some(ref tf) = target.filter {
            let params = select_best_index(tf, &collection.indexes).and_then(|best_index| {
                filter_to_index_scan(tf, best_index, None, &collection.fields, None, 0)
            });
            if let Some(params) = params {
                if looks_up_each_listed_value(&params) {
                    return Ok(None);
                }
                index_plan = Some(IndexPlan {
                    params,
                    limit_hint: None,
                });
            } else if or_filter_to_index_scan(tf, &collection.indexes, &collection.fields).is_some()
            {
                return Ok(None);
            }
        }
    }

    let mut root = PlanNode::Scan {
        collection: binding.id,
        projection: cols.field_ids.clone(),
        reverse: false,
        include_meta: cols.include_meta(),
    };
    if let Some(pred) = pred_expr {
        root = PlanNode::Filter {
            input: Box::new(root),
            predicates: flatten_and_vec(pred),
        };
    }
    if collection.policy.is_some() {
        root = PlanNode::AccessGate {
            input: Box::new(root),
            id_col: meta_base + 2,
        };
    }
    root = PlanNode::Aggregate {
        input: Box::new(root),
        group_by: Vec::new(),
        aggs: vec![AggSpec {
            kind: agg_kind,
            expr: agg_expr,
            filter: None,
        }],
        keep_group_members: false,
    };

    build_lowered(
        select,
        collection,
        runtime,
        cols.doc_id_mode(),
        OutputKind::TopLevelAggregate {
            agg_type: agg.aggregate_type,
            empty_zero: matches!(
                agg.aggregate_type,
                AggregateType::Count | AggregateType::Sum | AggregateType::Average
            ),
        },
        index_plan,
        None,
        target.filter.is_some(),
        PlanSpec {
            param_types: params.types,
            root,
        },
        params.values,
    )
}

/// Whether ordering by `name` sorts by something else the query returns under that name: an
/// alias wins over the field, and the existing engine sorts by what it holds.
fn orders_by_alias(select: &Select, name: &str) -> bool {
    select.fields.iter().any(|field| match field {
        Requestable::Field(field) => field.output_name() == name && field.name != name,
        Requestable::Aggregate(aggregate) => aggregate.output_name() == name,
        _ => false,
    })
}

fn lower_group_by(
    select: &Select,
    group_by: &crate::mapper::GroupBy,
    collection: &CollectionVersion,
    runtime: &SagaxRuntime,
    binding: &CollectionBinding,
    supports_index_queries: bool,
) -> Result<Option<LoweredQuery>> {
    if group_by.fields.is_empty() || select.show_deleted {
        return Ok(None);
    }
    if select
        .filter
        .as_ref()
        .is_some_and(Filter::has_relation_filters)
    {
        return Ok(None);
    }
    if select
        .order_by
        .as_ref()
        .is_some_and(|o| o.has_relation_order())
    {
        return Ok(None);
    }

    let mut cols = ScanColumns::new(binding, collection);
    let mut params = ParamBag::new();

    // GroupBy columns first (`0..G`).
    let mut gb_exprs = Vec::with_capacity(group_by.fields.len());
    let mut gb_col_indices: rapidhash::RapidHashMap<String, usize> =
        rapidhash::RapidHashMap::default();
    for (idx, field_name) in group_by.fields.iter().enumerate() {
        let expr = if field_name == "_docID" {
            cols.need_doc_id_in_pipeline = true;
            Expr::Column(cols.doc_id_col())
        } else {
            let Some((col_idx, _, _)) = cols.add_compared(field_name) else {
                return Ok(None);
            };
            Expr::Column(col_idx)
        };
        gb_exprs.push(expr);
        gb_col_indices.insert(field_name.clone(), idx);
    }

    let pred_expr = if let Some(ref f) = select.filter {
        let Some(expr) = lower_filter_expr(f, &mut cols, &mut params) else {
            return Ok(None);
        };
        Some(expr)
    } else {
        None
    };

    let mut aggs = Vec::new();
    let mut output_fields = Vec::with_capacity(select.fields.len());

    for req in &select.fields {
        match req {
            Requestable::Field(f) => {
                if f.name == "__typename" {
                    output_fields.push(OutputField {
                        key: f.output_name().to_owned(),
                        kind: OutputFieldKind::TypeName(collection.name.clone()),
                    });
                } else if let Some(&gb_idx) = gb_col_indices.get(&f.name) {
                    let kind = if f.name == "_docID" {
                        OutputFieldKind::EagerDocId { col_idx: gb_idx }
                    } else {
                        let is_float32 = collection
                            .fields
                            .iter()
                            .find(|fd| fd.name == f.name)
                            .is_some_and(|fd| {
                                matches!(
                                    fd.kind,
                                    FieldKind::Scalar(
                                        ScalarKind::Float32 | ScalarKind::NillableFloat32
                                    )
                                )
                            });
                        OutputFieldKind::Col {
                            col_idx: gb_idx,
                            render: ColumnRender::Projection { is_float32 },
                        }
                    };
                    output_fields.push(OutputField {
                        key: f.output_name().to_owned(),
                        kind,
                    });
                } else {
                    return Ok(None);
                }
            }
            Requestable::Aggregate(agg) => {
                if agg.filter.is_some() || agg.targets.len() != 1 {
                    return Ok(None);
                }
                let target = &agg.targets[0];
                if target.host_name != "GROUP"
                    || target.limit.is_some()
                    || target.order.is_some()
                    || target.group_by.is_some()
                    || target.filter.is_some()
                {
                    return Ok(None);
                }
                let agg_kind = match agg.aggregate_type {
                    AggregateType::Count => AggregateKind::Count,
                    AggregateType::Sum => AggregateKind::Sum,
                    AggregateType::Average => AggregateKind::Avg,
                    AggregateType::Min => AggregateKind::Min,
                    AggregateType::Max => AggregateKind::Max,
                };
                let expr = match (agg.aggregate_type, target.field_name.as_deref()) {
                    (AggregateType::Count, _) => None,
                    (_, Some(field_name)) => {
                        let Some((cidx, dt, is_f32)) = cols.add_compared(field_name) else {
                            return Ok(None);
                        };
                        if is_f32 && matches!(agg_kind, AggregateKind::Sum | AggregateKind::Avg) {
                            return Ok(None);
                        }
                        match dt {
                            DataType::Int64 => {}
                            DataType::Float64
                                if !matches!(agg_kind, AggregateKind::Min | AggregateKind::Max) => {
                            }
                            _ => return Ok(None),
                        }
                        Some(Expr::Column(cidx))
                    }
                    (_, None) => return Ok(None),
                };
                let out_col_idx = gb_exprs.len() + aggs.len();
                aggs.push(AggSpec {
                    kind: agg_kind,
                    expr,
                    filter: None,
                });
                output_fields.push(OutputField {
                    key: agg.output_name().to_owned(),
                    kind: OutputFieldKind::Col {
                        col_idx: out_col_idx,
                        render: ColumnRender::Aggregate(agg.aggregate_type),
                    },
                });
            }
            _ => return Ok(None),
        }
    }

    let meta_base = cols.field_ids.len() as u16;
    for e in &mut gb_exprs {
        ScanColumns::remap_expr(e, meta_base);
    }
    let mut pred_expr = pred_expr;
    if let Some(ref mut p) = pred_expr {
        ScanColumns::remap_expr(p, meta_base);
    }
    for a in &mut aggs {
        if let Some(ref mut e) = a.expr {
            ScanColumns::remap_expr(e, meta_base);
        }
    }

    let Some((index_plan, _)) = select_index_plan(select, collection, supports_index_queries)
    else {
        return Ok(None);
    };

    let mut root = PlanNode::Scan {
        collection: binding.id,
        projection: cols.field_ids.clone(),
        reverse: false,
        include_meta: cols.include_meta(),
    };
    if let Some(pred) = pred_expr {
        root = PlanNode::Filter {
            input: Box::new(root),
            predicates: flatten_and_vec(pred),
        };
    }
    if collection.policy.is_some() {
        root = PlanNode::AccessGate {
            input: Box::new(root),
            id_col: meta_base + 2,
        };
    }
    let aggregated = aggs
        .iter()
        .any(|spec| !matches!(spec.kind, AggregateKind::Count));
    root = PlanNode::Aggregate {
        input: Box::new(root),
        group_by: gb_exprs,
        aggs,
        keep_group_members: false,
    };

    // Optional Sort / TopK / Limit on grouped output columns.
    let mut sort_keys = Vec::new();
    if let Some(ref order_by) = select.order_by {
        for cond in &order_by.conditions {
            if cond.fields.len() != 1 {
                return Ok(None);
            }
            if orders_by_alias(select, &cond.fields[0]) {
                return Ok(None);
            }
            let Some(&gb_idx) = gb_col_indices.get(&cond.fields[0]) else {
                return Ok(None);
            };
            let (dir, nulls) = match cond.direction {
                OrderDirection::Asc => (SortDir::Asc, NullOrder::NullsFirst),
                OrderDirection::Desc => (SortDir::Desc, NullOrder::NullsLast),
            };
            sort_keys.push(SortKeySpec {
                expr: Expr::Column(gb_idx as u16),
                dir,
                nulls,
            });
        }
    }

    root = wrap_sort_limit(root, sort_keys, select.limit.as_ref(), &mut params)?;

    build_lowered(
        select,
        collection,
        runtime,
        cols.doc_id_mode(),
        OutputKind::Rows {
            fields: output_fields,
            aggregated,
        },
        index_plan,
        None,
        select.filter.is_some(),
        PlanSpec {
            param_types: params.types,
            root,
        },
        params.values,
    )
}

fn lower_flat_select(
    select: &Select,
    collection: &CollectionVersion,
    runtime: &SagaxRuntime,
    binding: &CollectionBinding,
    supports_index_queries: bool,
) -> Result<Option<LoweredQuery>> {
    if select
        .filter
        .as_ref()
        .is_some_and(Filter::has_relation_filters)
    {
        return Ok(None);
    }
    if select
        .order_by
        .as_ref()
        .is_some_and(|o| o.has_relation_order())
    {
        return Ok(None);
    }

    // Disallow aggregates inside flat select without `groupBy` (fall back cleanly).
    if select
        .fields
        .iter()
        .any(|f| matches!(f, Requestable::Aggregate(_)))
    {
        return Ok(None);
    }

    let mut cols = ScanColumns::new(binding, collection);
    let mut params = ParamBag::new();

    // 1. Collect filter first (determines whether `_docID` is needed eagerly).
    let pred_expr = if let Some(ref f) = select.filter {
        let Some(expr) = lower_filter_expr(f, &mut cols, &mut params) else {
            return Ok(None);
        };
        Some(expr)
    } else {
        None
    };

    // 2. Collect order keys (also before deciding late `_docID` resolution).
    let mut sort_keys = Vec::new();
    if let Some(ref order_by) = select.order_by {
        for cond in &order_by.conditions {
            if cond.fields.len() != 1 {
                return Ok(None);
            }
            let fname = &cond.fields[0];
            if orders_by_alias(select, fname) {
                return Ok(None);
            }
            let expr = if fname == "_docID" {
                cols.need_doc_id_in_pipeline = true;
                Expr::Column(cols.doc_id_col())
            } else {
                let Some((col_idx, _, _)) = cols.add_compared(fname) else {
                    return Ok(None);
                };
                Expr::Column(col_idx)
            };
            let (dir, nulls) = match cond.direction {
                OrderDirection::Asc => (SortDir::Asc, NullOrder::NullsFirst),
                OrderDirection::Desc => (SortDir::Desc, NullOrder::NullsLast),
            };
            sort_keys.push(SortKeySpec { expr, dir, nulls });
        }
    }

    // 3. Collect projected fields.
    enum ProjSpec {
        Scalar {
            key: String,
            scan_col: u16,
            is_float32: bool,
        },
        EagerDocId {
            key: String,
        },
        LateDocId {
            key: String,
        },
        Deleted {
            key: String,
        },
        TypeName {
            key: String,
        },
    }

    let mut proj_specs = Vec::with_capacity(select.fields.len());
    for req in &select.fields {
        let Requestable::Field(f) = req else {
            return Ok(None);
        };
        let key = f.output_name().to_owned();
        if f.name == "__typename" {
            proj_specs.push(ProjSpec::TypeName { key });
        } else if f.name == "_deleted" {
            if select.show_deleted {
                cols.need_deleted_col = true;
            }
            proj_specs.push(ProjSpec::Deleted { key });
        } else if f.name == "_docID" {
            if cols.need_doc_id_in_pipeline {
                proj_specs.push(ProjSpec::EagerDocId { key });
            } else {
                cols.need_doc_id_late = true;
                proj_specs.push(ProjSpec::LateDocId { key });
            }
        } else {
            let Some((scan_col, _, is_f32)) = cols.add_returned(&f.name) else {
                return Ok(None);
            };
            proj_specs.push(ProjSpec::Scalar {
                key,
                scan_col,
                is_float32: is_f32,
            });
        }
    }

    let mut pred_expr = pred_expr;
    let meta_base = cols.field_ids.len() as u16;
    if let Some(ref mut p) = pred_expr {
        ScanColumns::remap_expr(p, meta_base);
    }
    for k in &mut sort_keys {
        ScanColumns::remap_expr(&mut k.expr, meta_base);
    }

    // 4. Select optional index scan (mirroring Planner::try_select_index).
    let Some((index_plan, index_provides_order)) =
        select_index_plan(select, collection, supports_index_queries)
    else {
        return Ok(None);
    };

    let effective_sort_keys = if index_provides_order {
        Vec::new()
    } else {
        sort_keys
    };

    // 5. Build PlanNode DAG bottom-up.
    let mut root = PlanNode::Scan {
        collection: binding.id,
        projection: cols.field_ids.clone(),
        reverse: false,
        include_meta: cols.include_meta(),
    };

    if let Some(pred) = pred_expr {
        root = PlanNode::Filter {
            input: Box::new(root),
            predicates: flatten_and_vec(pred),
        };
    }

    if collection.policy.is_some() {
        root = PlanNode::AccessGate {
            input: Box::new(root),
            id_col: meta_base + 2,
        };
    }

    root = wrap_sort_limit(
        root,
        effective_sort_keys,
        select.limit.as_ref(),
        &mut params,
    )?;

    // Project only output columns so Sort/TopK/Filter never widen sink rows unnecessarily.
    let mut proj_exprs = Vec::new();
    let mut output_fields = Vec::with_capacity(proj_specs.len());
    let mut late_short_id_out_col: Option<usize> = None;

    for spec in proj_specs {
        match spec {
            ProjSpec::Scalar {
                key,
                scan_col,
                is_float32,
            } => {
                let col_idx = proj_exprs.len();
                proj_exprs.push(Expr::Column(scan_col));
                output_fields.push(OutputField {
                    key,
                    kind: OutputFieldKind::Col {
                        col_idx,
                        render: ColumnRender::Projection { is_float32 },
                    },
                });
            }
            ProjSpec::EagerDocId { key } => {
                let col_idx = proj_exprs.len();
                proj_exprs.push(Expr::Column(cols.doc_id_col()));
                output_fields.push(OutputField {
                    key,
                    kind: OutputFieldKind::EagerDocId { col_idx },
                });
            }
            ProjSpec::LateDocId { key } => {
                if late_short_id_out_col.is_none() {
                    let col_idx = proj_exprs.len();
                    proj_exprs.push(Expr::Column(cols.version_col()));
                    late_short_id_out_col = Some(col_idx);
                }
                output_fields.push(OutputField {
                    key,
                    kind: OutputFieldKind::LateDocId,
                });
            }
            ProjSpec::Deleted { key } => {
                if select.show_deleted {
                    let col_idx = proj_exprs.len();
                    proj_exprs.push(Expr::Column(cols.deleted_col()));
                    output_fields.push(OutputField {
                        key,
                        kind: OutputFieldKind::Col {
                            col_idx,
                            render: ColumnRender::Projection { is_float32: false },
                        },
                    });
                } else {
                    output_fields.push(OutputField {
                        key,
                        kind: OutputFieldKind::ConstBool(false),
                    });
                }
            }
            ProjSpec::TypeName { key } => {
                output_fields.push(OutputField {
                    key,
                    kind: OutputFieldKind::TypeName(collection.name.clone()),
                });
            }
        }
    }

    if !proj_exprs.is_empty() {
        let meta_base = cols.field_ids.len() as u16;
        for e in &mut proj_exprs {
            ScanColumns::remap_expr(e, meta_base);
        }
        root = PlanNode::Project {
            input: Box::new(root),
            exprs: proj_exprs,
        };
    }

    let doc_id_mode = match (cols.doc_id_mode(), late_short_id_out_col) {
        (DocIdMode::LateResolve { .. }, Some(idx)) => DocIdMode::LateResolve { short_id_col: idx },
        (DocIdMode::LateResolve { .. }, None) => DocIdMode::None,
        (mode, _) => mode,
    };

    // Push raw scan limit when neither filter nor order is active!
    let raw_scan_limit_hint =
        if index_plan.is_none() && select.filter.is_none() && select.order_by.is_none() {
            select.limit.as_ref().and_then(|l| {
                l.limit
                    .map(|lim| (lim as usize).saturating_add(l.offset as usize))
            })
        } else {
            None
        };

    build_lowered(
        select,
        collection,
        runtime,
        doc_id_mode,
        OutputKind::Rows {
            fields: output_fields,
            aggregated: false,
        },
        index_plan,
        raw_scan_limit_hint,
        select.filter.is_some(),
        PlanSpec {
            param_types: params.types,
            root,
        },
        params.values,
    )
}

fn wrap_sort_limit(
    mut root: PlanNode,
    sort_keys: Vec<SortKeySpec>,
    limit: Option<&crate::mapper::Limit>,
    params: &mut ParamBag,
) -> Result<PlanNode> {
    match (sort_keys.is_empty(), limit) {
        (true, None) => {}
        (true, Some(l)) => {
            if l.limit.is_some() || l.offset > 0 {
                let lim_i64 = l.limit.map(|v| v as i64).unwrap_or(-1);
                let lim_p = params.push(DataType::Int64, ScalarValue::Int64(lim_i64));
                let off_p = params.push(DataType::Int64, ScalarValue::Int64(l.offset as i64));
                root = PlanNode::Limit {
                    input: Box::new(root),
                    limit_param: lim_p,
                    offset_param: off_p,
                };
            }
        }
        (false, Some(l)) if l.limit.is_some() => {
            let lim = l.limit.unwrap_or(0) as i64;
            let off = l.offset as i64;
            if lim == 0 {
                let lim_p = params.push(DataType::Int64, ScalarValue::Int64(0));
                let off_p = params.push(DataType::Int64, ScalarValue::Int64(0));
                root = PlanNode::Limit {
                    input: Box::new(root),
                    limit_param: lim_p,
                    offset_param: off_p,
                };
            } else {
                let lim_p = params.push(DataType::Int64, ScalarValue::Int64(lim));
                let off_p = params.push(DataType::Int64, ScalarValue::Int64(off));
                root = PlanNode::TopK {
                    input: Box::new(root),
                    keys: sort_keys,
                    limit_param: lim_p,
                    offset_param: off_p,
                };
            }
        }
        (false, Some(l)) if l.offset > 0 => {
            root = PlanNode::Sort {
                input: Box::new(root),
                keys: sort_keys,
                prefix_sorted_len: 0,
            };
            let lim_p = params.push(DataType::Int64, ScalarValue::Int64(-1));
            let off_p = params.push(DataType::Int64, ScalarValue::Int64(l.offset as i64));
            root = PlanNode::Limit {
                input: Box::new(root),
                limit_param: lim_p,
                offset_param: off_p,
            };
        }
        (false, _) => {
            root = PlanNode::Sort {
                input: Box::new(root),
                keys: sort_keys,
                prefix_sorted_len: 0,
            };
        }
    }
    Ok(root)
}

/// The existing engine answers such a scan one index lookup per listed value, in the listed
/// order; a collection scan returns another order and reads every document.
fn looks_up_each_listed_value(params: &IndexScanParams) -> bool {
    matches!(
        params.scan_type,
        IndexScanType::OrScan { .. } | IndexScanType::InScan { .. }
    )
}

/// The index plan and whether it provides the order, or `None` for a query left to the existing
/// engine.
fn select_index_plan(
    select: &Select,
    collection: &CollectionVersion,
    supports_index_queries: bool,
) -> Option<(Option<IndexPlan>, bool)> {
    if !supports_index_queries || select.show_deleted || collection.indexes.is_empty() {
        return Some((None, false));
    }

    let has_policy = collection.policy.is_some();
    let page_follows_scan = select.filter.is_none() && select.group_by.is_none();
    let (hint_limit, hint_offset) = match &select.limit {
        Some(page) if page_follows_scan => (page.limit, page.offset),
        _ => (None, 0),
    };
    // Never bake limit into `IndexScanParams::limit` on policied collections so
    // non-bypass reads keep scanning past hidden documents; `IndexPlan::limit_hint`
    // is applied only when `AccessPlan::AllowAll` holds at execution time.
    let (scan_limit, scan_offset) = if has_policy {
        (None, 0)
    } else {
        (hint_limit, hint_offset)
    };

    if let Some(ref filter) = select.filter {
        if let Some(best_index) =
            prefer_ordered_sibling(select, collection, &IndexEstimates::default())
        {
            if let Some(params) = filter_to_index_scan(
                filter,
                best_index,
                select.order_by.as_ref(),
                &collection.fields,
                scan_limit,
                scan_offset,
            ) {
                if looks_up_each_listed_value(&params) {
                    return None;
                }
                let provides_ordering = select
                    .order_by
                    .as_ref()
                    .is_some_and(|o| can_be_ordered_by_filtered_index(o, best_index, filter).0);
                let limit_hint = if provides_ordering {
                    hint_limit.map(|l| (l as usize).saturating_add(hint_offset as usize))
                } else {
                    None
                };
                return Some((Some(IndexPlan { params, limit_hint }), provides_ordering));
            }
        }
        if or_filter_to_index_scan(filter, &collection.indexes, &collection.fields).is_some() {
            return None;
        }
    }

    if let Some(ref order_by) = select.order_by {
        for index in &collection.indexes {
            let (can_order, needs_reverse) = can_be_ordered_by_index(order_by, index);
            if can_order {
                let params = order_index_scan_params(index, needs_reverse, scan_limit, scan_offset);
                let limit_hint =
                    hint_limit.map(|l| (l as usize).saturating_add(hint_offset as usize));
                return Some((Some(IndexPlan { params, limit_hint }), true));
            }
        }
    }

    Some((None, false))
}

fn order_index_scan_params(
    index: &IndexDescription,
    needs_reverse: bool,
    limit: Option<u64>,
    offset: u64,
) -> IndexScanParams {
    let fetch_limit = limit.map(|lim| offset.saturating_add(lim));
    IndexScanParams {
        index_name: index.name.clone(),
        scan_type: IndexScanType::PrefixScan {
            prefix_values: vec![],
            reverse: needs_reverse,
        },
        limit: fetch_limit,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    }
}

fn flatten_and_vec(expr: Expr) -> Vec<Expr> {
    fn rec(e: Expr, out: &mut Vec<Expr>) {
        match e {
            Expr::Binary {
                op: BinaryOp::And,
                left,
                right,
            } => {
                rec(*left, out);
                rec(*right, out);
            }
            other => out.push(other),
        }
    }
    let mut out = Vec::new();
    rec(expr, &mut out);
    out
}

#[allow(clippy::too_many_arguments)]
fn build_lowered(
    select: &Select,
    collection: &CollectionVersion,
    runtime: &SagaxRuntime,
    doc_id_mode: DocIdMode,
    output: OutputKind,
    index_scan: Option<IndexPlan>,
    raw_scan_limit_hint: Option<usize>,
    has_filter: bool,
    spec: PlanSpec,
    params: Vec<ScalarValue>,
) -> Result<Option<LoweredQuery>> {
    // Enforce the same policy-gating invariant on locally lowered plans as on
    // P2P peer plans so no lowering path can ever emit an ungated policied scan.
    let snap = runtime.bindings.load();
    if !super::sharing::peer_plan_respects_policies(&spec.root, None, &snap) {
        return Ok(None);
    }
    let access_gate_id_col = super::sharing::single_access_gate_id_col(&spec.root);
    let has_access_gate = collection.policy.is_some();
    if has_access_gate != access_gate_id_col.is_some() {
        return Ok(None);
    }
    let mut plan_bytes = Vec::new();
    encode_plan(&spec, &mut plan_bytes)
        .map_err(|e| crate::error::QueryError::execution(format!("sagax plan encode: {e}")))?;
    let Ok(prepared) = runtime.prepare_kept(&plan_bytes) else {
        return Ok(None);
    };
    Ok(Some(LoweredQuery {
        collection_name: select.collection_name.clone(),
        version_id: collection.version_id.clone(),
        plan_bytes,
        prepared: Arc::new(prepared),
        params,
        doc_id_mode,
        output,
        index_scan,
        raw_scan_limit_hint,
        show_deleted: select.show_deleted,
        has_filter,
        has_limit: select.limit.as_ref().is_some_and(|l| l.limit.is_some()),
        has_access_gate,
        access_gate_id_col,
    }))
}
