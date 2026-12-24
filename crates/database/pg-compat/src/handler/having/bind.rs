use pgwire::api::Type;
use pgwire::error::PgWireResult;
use schema::ScalarKind;
use sqlparser::ast::{
    BinaryOperator, DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, Ident, UnaryOperator, Value,
};

use super::super::{pg_error, translation_error};
use super::aggregate::Aggregate;
use super::decimal::Decimal;
use super::expression::Expression;
use super::Input;
use crate::bridge::expr::typed_graphql_value;
use crate::bridge::join::{alias_name, JoinPlan};
use crate::bridge::AggFunc;

pub(super) struct Binder<'query> {
    pub inputs: &'query [Input],
    /// Resolves the qualifiers of a joined query as its ON and WHERE do.
    join: Option<&'query JoinPlan>,
    pub group_ast: Vec<Expr>,
    pub keys: Vec<Expression>,
    pub aggregates: Vec<Aggregate>,
    identities: Vec<Function>,
    describe: bool,
}

impl<'query> Binder<'query> {
    pub fn new(inputs: &'query [Input], join: Option<&'query JoinPlan>, describe: bool) -> Self {
        Self {
            inputs,
            join,
            group_ast: Vec::new(),
            keys: Vec::new(),
            aggregates: Vec::new(),
            identities: Vec::new(),
            describe,
        }
    }

    pub fn column(&self, parts: &[Ident]) -> PgWireResult<usize> {
        let name = &parts.last().unwrap().value;
        let qualifier = parts.len().checked_sub(2).map(|index| &parts[index]);
        let slot = match (self.join, qualifier) {
            (Some(join), Some(_)) => join
                .predicate_table(&Expr::CompoundIdentifier(parts.to_vec()))
                .map_err(translation_error)?
                .map(|table| table.slot()),
            _ => None,
        };
        let mut matches = self.inputs.iter().enumerate().filter(|(_, input)| {
            input.field == *name
                && match (slot, qualifier) {
                    (Some(slot), _) => input.slot == slot,
                    (None, Some(qualifier)) => {
                        input.source == qualifier.value || input.source == alias_name(qualifier)
                    }
                    (None, None) => true,
                }
        });
        let index = matches.next().map(|(index, _)| index).ok_or_else(|| {
            let column = parts
                .iter()
                .map(|part| part.value.as_str())
                .collect::<Vec<_>>()
                .join(".");
            pg_error("42703", format!("column \"{column}\" does not exist"))
        })?;
        if matches.next().is_some() {
            return Err(pg_error(
                "42702",
                format!("column reference \"{name}\" is ambiguous"),
            ));
        }
        Ok(index)
    }

    pub fn expression(&mut self, expr: &Expr, grouped: bool) -> PgWireResult<Expression> {
        let expr = peel(expr);
        if grouped {
            if let Ok(candidate) = self.expression(expr, false) {
                if let Some(index) = self.keys.iter().position(|key| *key == candidate) {
                    return Ok(Expression::Key(index, self.keys[index].datatype()));
                }
            }
            if let Some(index) = self.group_ast.iter().position(|key| peel(key) == expr) {
                return Ok(Expression::Key(index, self.keys[index].datatype()));
            }
        }
        Ok(match expr {
            Expr::Identifier(ident) => self.input(std::slice::from_ref(ident), grouped)?,
            Expr::CompoundIdentifier(parts) => self.input(parts, grouped)?,
            Expr::Value(value) => Expression::Literal(match &value.value {
                Value::Placeholder(_) if self.describe => serde_json::Value::Null,
                Value::Number(text, _) => return number(text),
                Value::SingleQuotedString(value) => value.clone().into(),
                Value::Boolean(value) => (*value).into(),
                Value::Null => serde_json::Value::Null,
                _ => return Err(unsupported(format!("unsupported SQL literal: {expr}"))),
            }),
            Expr::BinaryOp { left, op, right } => {
                use BinaryOperator::*;
                if !matches!(
                    op,
                    And | Or
                        | Eq
                        | NotEq
                        | Gt
                        | GtEq
                        | Lt
                        | LtEq
                        | Plus
                        | Minus
                        | Multiply
                        | Divide
                        | Modulo
                        | StringConcat
                ) {
                    return Err(unsupported(format!("unsupported HAVING operator: {op}")));
                }
                let mut sides = (
                    self.expression(left, grouped)?,
                    self.expression(right, grouped)?,
                );
                if matches!(op, Eq | NotEq | Gt | GtEq | Lt | LtEq) {
                    let typed = (
                        typed_literal(left, right, &sides.1, grouped)?,
                        typed_literal(right, left, &sides.0, grouped)?,
                    );
                    sides = (typed.0.unwrap_or(sides.0), typed.1.unwrap_or(sides.1));
                }
                Expression::Binary(Box::new(sides.0), op.clone(), Box::new(sides.1))
            }
            Expr::UnaryOp { op, expr } => {
                // The sign belongs to the literal: -9223372036854775808 fits.
                match (op, number_text(expr)) {
                    (UnaryOperator::Minus, Some(text)) => return number(&format!("-{text}")),
                    (UnaryOperator::Plus, Some(text)) => return number(text),
                    _ => {}
                }
                Expression::Unary(*op, Box::new(self.expression(expr, grouped)?))
            }
            Expr::IsNull(expr) => {
                Expression::IsNull(Box::new(self.expression(expr, grouped)?), false)
            }
            Expr::IsNotNull(expr) => {
                Expression::IsNull(Box::new(self.expression(expr, grouped)?), true)
            }
            Expr::Like {
                expr,
                pattern,
                negated,
                escape_char,
                ..
            } => Expression::Pattern {
                escape: escape_char.clone(),
                value: Box::new(self.expression(expr, grouped)?),
                pattern: Box::new(self.pattern(pattern, grouped)?),
                negated: *negated,
                case_insensitive: false,
            },
            Expr::ILike {
                expr,
                pattern,
                negated,
                escape_char,
                ..
            } => Expression::Pattern {
                escape: escape_char.clone(),
                value: Box::new(self.expression(expr, grouped)?),
                pattern: Box::new(self.pattern(pattern, grouped)?),
                negated: *negated,
                case_insensitive: true,
            },
            Expr::Function(function) => self.function(function, grouped)?,
            Expr::Case {
                operand,
                conditions,
                else_result,
            } => {
                let compared = operand
                    .as_deref()
                    .map(|expression| {
                        PgWireResult::Ok((expression, self.expression(expression, grouped)?))
                    })
                    .transpose()?;
                let cases = conditions
                    .iter()
                    .map(|case| {
                        let mut condition = self.expression(&case.condition, grouped)?;
                        if let Some((expression, operand)) = &compared {
                            condition =
                                typed_literal(&case.condition, expression, operand, grouped)?
                                    .unwrap_or(condition);
                        }
                        Ok((condition, self.expression(&case.result, grouped)?))
                    })
                    .collect::<PgWireResult<_>>()?;
                let otherwise = else_result
                    .as_ref()
                    .map(|expression| self.expression(expression, grouped).map(Box::new))
                    .transpose()?;
                Expression::Case(
                    compared.map(|(_, operand)| Box::new(operand)),
                    cases,
                    otherwise,
                )
            }
            Expr::Cast {
                expr, data_type, ..
            } => {
                let datatype = match data_type.to_string().to_lowercase().as_str() {
                    "smallint" | "int2" => Type::INT2,
                    "int" | "integer" | "int4" => Type::INT4,
                    "bigint" | "int8" => Type::INT8,
                    "float" | "float4" | "float8" | "double" | "double precision" | "numeric"
                    | "decimal" => Type::FLOAT8,
                    "text" | "varchar" | "character varying" => Type::TEXT,
                    _ => return Err(unsupported(format!("unsupported cast type: {data_type}"))),
                };
                Expression::Cast(Box::new(self.expression(expr, grouped)?), datatype)
            }
            _ => {
                return Err(unsupported(format!(
                    "unsupported HAVING expression: {expr}"
                )))
            }
        })
    }

    /// A pattern is text, also when a parameter such as 123 looks numeric.
    fn pattern(&mut self, expr: &Expr, grouped: bool) -> PgWireResult<Expression> {
        if matches!(literal(expr), Some(Value::Number(..))) {
            return literal_as(expr, ScalarKind::NillableString);
        }
        self.expression(expr, grouped)
    }

    fn input(&self, parts: &[Ident], grouped: bool) -> PgWireResult<Expression> {
        // An unknown name is reported before a missing GROUP BY entry.
        let index = self.column(parts)?;
        if grouped {
            return Err(pg_error(
                "42803",
                format!(
                    "column \"{}\" must appear in the GROUP BY clause or be used in an aggregate function",
                    parts.last().unwrap().value
                ),
            ));
        }
        Ok(Expression::Column(
            index,
            self.inputs[index].datatype.clone(),
        ))
    }

    fn function(&mut self, function: &Function, grouped: bool) -> PgWireResult<Expression> {
        let name = function.name.to_string().to_lowercase();
        if function.over.is_some() {
            return Err(unsupported(
                "aggregate window functions are not supported in HAVING queries",
            ));
        }
        if function.uses_odbc_syntax
            || function.null_treatment.is_some()
            || !matches!(function.parameters, FunctionArguments::None)
            || !function.within_group.is_empty()
        {
            return Err(unsupported("unsupported aggregate function modifiers"));
        }
        let FunctionArguments::List(args) = &function.args else {
            return Err(unsupported(
                "aggregate functions require exactly one argument",
            ));
        };
        if !args.clauses.is_empty() {
            return Err(unsupported("unsupported aggregate argument modifiers"));
        }
        let kind = match name.as_str() {
            "count" => Some(AggFunc::Count),
            "sum" => Some(AggFunc::Sum),
            "avg" => Some(AggFunc::Avg),
            "min" => Some(AggFunc::Min),
            "max" => Some(AggFunc::Max),
            _ => None,
        };
        if let Some(kind) = kind {
            if !grouped {
                return Err(pg_error(
                    "42803",
                    "aggregate functions are not allowed in row expressions".into(),
                ));
            }
            if args.args.len() != 1 {
                return Err(unsupported(
                    "aggregate functions require exactly one argument",
                ));
            }
            if let Some(index) = self
                .identities
                .iter()
                .position(|identity| identity == function)
            {
                return Ok(Expression::Aggregate(
                    index,
                    self.aggregates[index].datatype.clone(),
                ));
            }
            let argument = match &args.args[0] {
                FunctionArg::Unnamed(FunctionArgExpr::Wildcard) if kind == AggFunc::Count => None,
                FunctionArg::Unnamed(FunctionArgExpr::Expr(expression)) => {
                    Some(self.expression(expression, false)?)
                }
                _ => {
                    return Err(unsupported(
                        "aggregate functions require one expression or COUNT(*)",
                    ))
                }
            };
            let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
            if distinct && argument.is_none() {
                return Err(unsupported("DISTINCT requires an aggregate expression"));
            }
            let filter = function
                .filter
                .as_ref()
                .map(|expression| self.expression(expression, false))
                .transpose()?;
            let datatype = match kind {
                AggFunc::Count => Type::INT8,
                AggFunc::Avg => Type::FLOAT8,
                _ => argument.as_ref().unwrap().datatype(),
            };
            let index = self.aggregates.len();
            self.identities.push(function.clone());
            self.aggregates.push(Aggregate {
                kind,
                argument,
                filter,
                distinct,
                datatype: datatype.clone(),
            });
            return Ok(Expression::Aggregate(index, datatype));
        }
        if function.filter.is_some() || args.duplicate_treatment.is_some() {
            return Err(unsupported(
                "scalar functions do not accept aggregate modifiers",
            ));
        }
        if !matches!(name.as_str(), "lower" | "upper" | "abs" | "coalesce") {
            return Err(unsupported(format!("unsupported scalar function: {name}")));
        }
        if args.args.is_empty() || name != "coalesce" && args.args.len() != 1 {
            return Err(unsupported("invalid scalar function argument count"));
        }
        let args = args
            .args
            .iter()
            .map(|argument| match argument {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(expression)) => {
                    self.expression(expression, grouped)
                }
                _ => Err(unsupported("scalar function requires expression arguments")),
            })
            .collect::<PgWireResult<_>>()?;
        Ok(Expression::Scalar(name, args))
    }
}

pub(super) fn peel(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

/// The literal under parentheses and signs.
fn literal(mut expr: &Expr) -> Option<&Value> {
    loop {
        match expr {
            Expr::Nested(inner)
            | Expr::UnaryOp {
                op: UnaryOperator::Plus | UnaryOperator::Minus,
                expr: inner,
            } => expr = inner,
            Expr::Value(value) => return Some(&value.value),
            _ => return None,
        }
    }
}

/// A literal compared with a typed value, read as that type by the rules a
/// plain WHERE uses. Parameters arrive as such literals. HAVING leaves text
/// that does not parse to the comparison, which refuses it.
fn typed_literal(
    expr: &Expr,
    other: &Expr,
    other_side: &Expression,
    grouped: bool,
) -> PgWireResult<Option<Expression>> {
    let kind = match (literal(expr), literal(other), other_side.datatype()) {
        (Some(Value::SingleQuotedString(_)), Some(Value::SingleQuotedString(_)), _) => {
            return Ok(None)
        }
        (Some(Value::SingleQuotedString(_)), _, Type::BOOL) => ScalarKind::NillableBool,
        (Some(Value::SingleQuotedString(_)), _, Type::INT8) => ScalarKind::NillableInt,
        (Some(Value::SingleQuotedString(_)), _, Type::FLOAT8) => ScalarKind::NillableFloat64,
        (Some(Value::Number(..)), None, Type::TEXT) => ScalarKind::NillableString,
        _ => return Ok(None),
    };
    match literal_as(expr, kind) {
        Err(_) if grouped => Ok(None),
        typed => typed.map(Some),
    }
}

fn literal_as(expr: &Expr, kind: ScalarKind) -> PgWireResult<Expression> {
    let text = typed_graphql_value(expr, Some(&kind)).map_err(translation_error)?;
    serde_json::from_str(&text)
        .map(Expression::Literal)
        .map_err(|_| unsupported(format!("invalid literal: {text}")))
}

fn number_text(expr: &Expr) -> Option<&str> {
    match peel(expr) {
        Expr::Value(value) => match &value.value {
            Value::Number(text, _) => Some(text),
            _ => None,
        },
        _ => None,
    }
}

fn number(text: &str) -> PgWireResult<Expression> {
    Ok(match text.parse::<i64>() {
        Ok(value) => Expression::Literal(value.into()),
        Err(_) => Expression::Decimal(Decimal::parse(text)?),
    })
}

pub(super) fn unsupported(message: impl Into<String>) -> pgwire::error::PgWireError {
    pg_error("42601", format!("unsupported SQL: {}", message.into()))
}
