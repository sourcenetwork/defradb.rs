use pgwire::api::Type;
use pgwire::error::PgWireResult;
use sqlparser::ast::{
    BinaryOperator, DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, Value,
};

use super::super::pg_error;
use super::aggregate::Aggregate;
use super::expression::Expression;
use super::value::number;
use super::Input;
use crate::bridge::AggFunc;
use crate::identifier::FoldedIdent as _;

pub(super) struct Binder<'query> {
    pub inputs: &'query [Input],
    pub group_ast: Vec<Expr>,
    pub keys: Vec<Expression>,
    pub aggregates: Vec<Aggregate>,
    identities: Vec<Function>,
    describe: bool,
}

impl<'query> Binder<'query> {
    pub fn new(inputs: &'query [Input], describe: bool) -> Self {
        Self {
            inputs,
            group_ast: Vec::new(),
            keys: Vec::new(),
            aggregates: Vec::new(),
            identities: Vec::new(),
            describe,
        }
    }

    pub fn column(&self, parts: &[&str]) -> PgWireResult<usize> {
        let name = parts.last().unwrap();
        let qualifier = parts.len().checked_sub(2).map(|index| parts[index]);
        let mut matches = self.inputs.iter().enumerate().filter(|(_, input)| {
            input.field == *name && qualifier.is_none_or(|qualifier| input.source == qualifier)
        });
        let index = matches.next().map(|(index, _)| index).ok_or_else(|| {
            pg_error(
                "42703",
                format!("column \"{}\" does not exist", parts.join(".")),
            )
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
            Expr::Identifier(ident) => self.input(&[&ident.folded()], grouped)?,
            Expr::CompoundIdentifier(parts) => self.input(
                &parts
                    .iter()
                    .map(|part| part.folded())
                    .collect::<Vec<_>>()
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                grouped,
            )?,
            Expr::Value(value) => Expression::Literal(match &value.value {
                Value::Placeholder(_) if self.describe => serde_json::Value::Null,
                Value::Number(text, _) => number(text)?,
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
                Expression::Binary(
                    Box::new(self.expression(left, grouped)?),
                    op.clone(),
                    Box::new(self.expression(right, grouped)?),
                )
            }
            Expr::UnaryOp { op, expr } => {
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
                pattern: Box::new(self.expression(pattern, grouped)?),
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
                pattern: Box::new(self.expression(pattern, grouped)?),
                negated: *negated,
                case_insensitive: true,
            },
            Expr::Function(function) => self.function(function, grouped)?,
            Expr::Case {
                operand,
                conditions,
                else_result,
            } => Expression::Case(
                operand
                    .as_ref()
                    .map(|expression| self.expression(expression, grouped).map(Box::new))
                    .transpose()?,
                conditions
                    .iter()
                    .map(|case| {
                        Ok((
                            self.expression(&case.condition, grouped)?,
                            self.expression(&case.result, grouped)?,
                        ))
                    })
                    .collect::<PgWireResult<_>>()?,
                else_result
                    .as_ref()
                    .map(|expression| self.expression(expression, grouped).map(Box::new))
                    .transpose()?,
            ),
            Expr::Cast {
                expr, data_type, ..
            } => {
                let name = data_type.to_string().to_lowercase();
                let datatype = if name.contains("int") {
                    Type::INT8
                } else if name.contains("float")
                    || name.contains("double")
                    || name.contains("numeric")
                    || name.contains("decimal")
                {
                    Type::FLOAT8
                } else if name.contains("text") || name.contains("char") {
                    Type::TEXT
                } else {
                    return Err(unsupported(format!("unsupported cast type: {data_type}")));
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

    fn input(&self, parts: &[&str], grouped: bool) -> PgWireResult<Expression> {
        if grouped {
            return Err(pg_error("42803",format!("column \"{}\" must appear in the GROUP BY clause or be used in an aggregate function",parts.last().unwrap())));
        }
        let index = self.column(parts)?;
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

pub(super) fn unsupported(message: impl Into<String>) -> pgwire::error::PgWireError {
    pg_error("42601", format!("unsupported SQL: {}", message.into()))
}
