use std::collections::hash_map::Entry;
use std::io;
use std::ops::ControlFlow;
use std::sync::Arc;

use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use rapidhash::{HashMapExt, RapidHashMap};
use schema::{CollectionVersion, ScalarKind};
use serde_json::Value;
use sqlparser::ast::{BinaryOperator, Expr, Query, UnaryOperator, Visit, Visitor};

use super::bind::Column;
use super::{pg_error, Budget, JoinClause, JoinPlan, JoinType, Key, OnTypes, WorkSlice};
use crate::bridge::expr::{bind_filter, peel_nested, Filter};
use crate::bridge::{graphql_name, FieldTypeMap};
use crate::encode::pg_type_name;
use crate::handler::translation_error;

/// Split only top-level conjunctions. A disjunction or negation must be
/// evaluated as a unit, with the types belonging to that input occurrence.
pub(super) fn filters<'plan>(
    plan: &JoinPlan,
    predicate: Option<&'plan Expr>,
    schemas: &[Arc<CollectionVersion>],
) -> PgWireResult<Vec<Vec<Filter<'plan>>>> {
    let mut slots: Vec<_> = (0..schemas.len()).map(|_| Vec::new()).collect();
    let Some(predicate) = predicate else {
        return Ok(slots);
    };
    let mut rejects_null = vec![false; plan.joins.len()];
    let mut scope = PredicateScope {
        plan,
        schemas,
        owner: None,
        types: FieldTypeMap::default(),
        pattern: None,
    };
    scope.bind(predicate, &mut slots, &mut rejects_null)?;
    // An unmatched LEFT input would pass a null-accepting predicate. It is
    // safe to push only if another conjunct on that input demands a match.
    for (index, join) in plan.joins.iter().enumerate() {
        if join.join_type == JoinType::Left && !slots[index + 1].is_empty() && !rejects_null[index]
        {
            return Err(pg_error(
                "42601",
                "unsupported SQL: LEFT JOIN null tests require post-join filtering".into(),
            ));
        }
    }
    Ok(slots)
}

/// Would WHERE keep an unmatched right input? Push NOT through AND/OR so
/// UNKNOWN comparisons never pass, even under negation.
fn matches_null_row(expr: &Expr, negated: bool) -> bool {
    match peel_nested(expr) {
        Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr,
        } => matches_null_row(expr, !negated),
        Expr::BinaryOp {
            left,
            op: op @ (BinaryOperator::And | BinaryOperator::Or),
            right,
        } => {
            if matches!(op, BinaryOperator::And) ^ negated {
                matches_null_row(left, negated) && matches_null_row(right, negated)
            } else {
                matches_null_row(left, negated) || matches_null_row(right, negated)
            }
        }
        Expr::IsNull(_) => !negated,
        Expr::IsNotNull(_) => negated,
        _ => false,
    }
}

struct PredicateScope<'a> {
    plan: &'a JoinPlan,
    schemas: &'a [Arc<CollectionVersion>],
    owner: Option<usize>,
    types: FieldTypeMap,
    pattern: Option<&'static str>,
}

impl Visitor for PredicateScope<'_> {
    type Break = PgWireError;

    // The left operand of IN still belongs to the outer scope. Stop at the
    // subquery itself, before any of its names leak into this join.
    fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<Self::Break> {
        ControlFlow::Break(pg_error(
            "42601",
            "unsupported SQL: subquery in JOIN predicate".into(),
        ))
    }

    fn pre_visit_expr(&mut self, part: &Expr) -> ControlFlow<Self::Break> {
        match self.resolve(part) {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => ControlFlow::Break(error),
        }
    }
}

impl PredicateScope<'_> {
    fn resolve(&mut self, part: &Expr) -> PgWireResult<()> {
        // LIKE's first operand is its column. Nested parentheses don't
        // change the operator or the type of the operand.
        if let Expr::Nested(_) = part {
            return Ok(());
        }
        let pattern = self.pattern.take();
        let field = match part {
            Expr::Like { .. } | Expr::ILike { .. } => {
                self.pattern = Some(if matches!(part, Expr::Like { .. }) {
                    "LIKE"
                } else {
                    "ILIKE"
                });
                return Ok(());
            }
            Expr::Identifier(name) => &name.value,
            Expr::CompoundIdentifier(parts) => &parts.last().unwrap().value,
            _ => return Ok(()),
        };
        // Before the column is looked up: a name that is not a GraphQL name is
        // refused as such, not as a column the join does not have.
        graphql_name(field).map_err(translation_error)?;
        let table = self.plan.predicate_table(part).map_err(translation_error)?;
        let column = Column::resolve(self.schemas, self.plan, table.as_ref(), field)?;
        let kind = column.kind.unwrap_or(ScalarKind::None);
        if let Some(operator) = pattern {
            if !matches!(kind.base_kind(), ScalarKind::NillableString) {
                return Err(pg_error(
                    "42883",
                    format!(
                        "operator does not exist: {} {operator} text",
                        pg_type_name(&column.ty)
                    ),
                ));
            }
        }
        if self
            .owner
            .replace(column.table)
            .is_some_and(|slot| slot != column.table)
        {
            return Err(pg_error(
                "42601",
                "unsupported SQL: JOIN predicate must identify one input".into(),
            ));
        }
        self.types.insert(field.clone(), kind);
        Ok(())
    }

    fn bind<'plan>(
        &mut self,
        expr: &'plan Expr,
        slots: &mut [Vec<Filter<'plan>>],
        rejects_null: &mut [bool],
    ) -> PgWireResult<()> {
        let expr = peel_nested(expr);
        if let Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } = expr
        {
            self.bind(left, slots, rejects_null)?;
            return self.bind(right, slots, rejects_null);
        }
        if let ControlFlow::Break(error) = expr.visit(self) {
            return Err(error);
        }
        let filter = bind_filter(expr, Some(&self.types)).map_err(translation_error)?;
        let owner = self.owner.take().unwrap_or(0);
        self.types.clear();
        if owner != 0 && self.plan.joins[owner - 1].join_type == JoinType::Left {
            rejects_null[owner - 1] |= !matches_null_row(expr, false);
        }
        slots[owner].push(filter);
        Ok(())
    }
}

pub(super) enum KeyPredicate {
    Empty,
    In(String),
    Scan,
}

// Escaping can expand one input byte into six. Charge capacity before each
// growth, including room for the predicate in the arguments and query text.
struct Literal {
    bytes: Vec<u8>,
    scratch: Budget,
}

impl Literal {
    fn append(&mut self, bytes: &[u8]) -> PgWireResult<()> {
        let capacity = self.bytes.capacity();
        let spare = capacity - self.bytes.len();
        if bytes.len() > spare {
            let growth = capacity
                .max(8)
                .min(self.scratch.0 / 4)
                .max(bytes.len() - spare);
            self.scratch.debit(growth.saturating_mul(4))?;
            self.bytes.reserve_exact(spare + growth);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

impl io::Write for Literal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.append(bytes).map_err(|_| io::ErrorKind::OutOfMemory)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) async fn key_predicate(
    join: &JoinClause,
    types: &OnTypes,
    rows: &[Value],
    budget: &Budget,
    slice: &mut WorkSlice,
) -> PgWireResult<KeyPredicate> {
    let mut keys = RapidHashMap::new();
    // Neither the deduplication table nor the query buffer survives this fetch.
    let mut literal = Literal {
        bytes: Vec::new(),
        scratch: Budget(budget.0),
    };
    for doc in rows {
        slice.step().await;
        let Some(value) = doc.get(&join.left.field).filter(|v| !v.is_null()) else {
            continue;
        };
        // A scalar _in predicate cannot express recursive JSONB equality,
        // and could exclude equal numbers with different JSON spellings.
        if types.right == Type::JSONB
            || types.left == Type::JSONB
            || types.right == Type::BYTEA
            || types.left == Type::BYTEA
        {
            return Ok(KeyPredicate::Scan);
        }
        let key = Key::on(&types.left, &types.right, value)?;
        if let Key::Float(bits) = key {
            let number = f64::from_bits(bits);
            if types.right == Type::INT8 {
                if number.fract() != 0.0 {
                    continue;
                }
                // Several bigints can promote to the same double. A single
                // integer literal would incorrectly discard some matches.
                if number.abs() >= (1_u64 << 53) as f64 {
                    return Ok(KeyPredicate::Scan);
                }
            } else if types.right == Type::FLOAT4 && number != f64::from(number as f32) {
                continue;
            }
        }
        let Entry::Vacant(entry) = keys.entry(key) else {
            continue;
        };
        literal.scratch.debit(4 * (size_of::<Key>() + 1))?;
        entry.insert(());
        if literal.bytes.is_empty() {
            literal.append(join.right.field.as_bytes())?;
            literal.append(b": {_in: [")?;
        } else {
            literal.append(b",")?;
        }
        key.write_literal(&mut literal, &types.right)
            .map_err(|err| {
                if err.io_error_kind() == Some(io::ErrorKind::OutOfMemory) {
                    Budget::exceeded()
                } else {
                    PgWireError::ApiError(Box::new(err))
                }
            })?;
    }
    if literal.bytes.is_empty() {
        return Ok(KeyPredicate::Empty);
    }
    literal.append(b"]}")?;
    Ok(KeyPredicate::In(
        String::from_utf8(literal.bytes).expect("JSON literals are UTF-8"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use serde_json::json;

    #[test]
    fn an_escaped_key_must_fit_before_the_next_key_is_examined() {
        let plan = super::super::tests::plan("SELECT a.id FROM a JOIN b ON a.id = b.id");
        let types = OnTypes {
            left: Type::TEXT,
            right: Type::TEXT,
        };
        let rows = [json!({"id": "\u{1}".repeat(128)}), json!({"id": "next"})];
        let mut slice = WorkSlice::default();
        let result = key_predicate(&plan.joins[0], &types, &rows, &Budget(1024), &mut slice)
            .now_or_never()
            .unwrap();
        assert!(matches!(result, Err(PgWireError::UserError(info)) if info.code == "54000"));
        assert_eq!(slice.0, 1);
    }
}
