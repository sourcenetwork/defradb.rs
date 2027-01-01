use pgwire::api::Type;
use pgwire::error::PgWireResult;
use schema::ScalarKind;
use sqlparser::ast::{
    BinaryOperator, CastKind, DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, Ident, UnaryOperator, Value,
};

use super::super::{pg_error, translation_error};
use super::aggregate::Aggregate;
use super::decimal::Decimal;
use super::expression::Expression;
use super::value::is_float;
use super::Input;
use crate::bridge::expr::typed_graphql_value;
use crate::bridge::join::{alias_name, JoinPlan};
use crate::bridge::AggFunc;
use crate::encode::pg_type_name;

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
        // A single table lives in `public`; a join checks the schema itself.
        let schema = parts.len().checked_sub(3).map(|index| &parts[..=index]);
        let known = slot.is_some()
            || schema.is_none_or(|schema| schema.len() == 1 && alias_name(&schema[0]) == "public");
        let mut matches = self.inputs.iter().enumerate().filter(|(_, input)| {
            known
                && input.field == *name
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

    pub(super) fn predicate(
        &mut self,
        expr: &Expr,
        grouped: bool,
        context: &str,
    ) -> PgWireResult<Expression> {
        let bound = self.expression(expr, grouped)?;
        if bound.datatype() != Type::BOOL
            && !matches!(bound, Expression::Literal(serde_json::Value::Null))
        {
            return Err(pg_error(
                "42804",
                format!("argument of {context} must be type boolean"),
            ));
        }
        Ok(bound)
    }

    pub fn expression(&mut self, expr: &Expr, grouped: bool) -> PgWireResult<Expression> {
        let expr = peel(expr);
        if grouped && !self.keys.is_empty() {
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
                let sides = if matches!(op, And | Or) {
                    (
                        self.predicate(left, grouped, "Boolean expression")?,
                        self.predicate(right, grouped, "Boolean expression")?,
                    )
                } else if !matches!(op, Eq | NotEq | Gt | GtEq | Lt | LtEq) {
                    (
                        self.expression(left, grouped)?,
                        self.expression(right, grouped)?,
                    )
                } else {
                    let (value, mut items) =
                        self.comparison_items(left, [right.as_ref()], grouped)?;
                    (value, items.pop().expect("one comparison operand"))
                };
                Expression::Binary(Box::new(sides.0), op.clone(), Box::new(sides.1))
            }
            Expr::UnaryOp { op, expr } => {
                // The sign belongs to the literal: -9223372036854775808 fits.
                if let Some((minus, text)) = signed_number(expr) {
                    match op {
                        UnaryOperator::Minus if !minus => return number(&format!("-{text}")),
                        UnaryOperator::Minus => return number(text),
                        UnaryOperator::Plus if minus => return number(&format!("-{text}")),
                        UnaryOperator::Plus => return number(text),
                        _ => {}
                    }
                }
                let inner = match op {
                    UnaryOperator::Not => self.predicate(expr, grouped, "NOT")?,
                    UnaryOperator::Plus | UnaryOperator::Minus => {
                        let inner = self.expression(expr, grouped)?;
                        let kind = inner.datatype();
                        if kind != Type::INT8
                            && !is_float(&kind)
                            && !matches!(inner, Expression::Literal(serde_json::Value::Null))
                        {
                            return Err(pg_error(
                                "42804",
                                "unary sign requires a numeric operand".into(),
                            ));
                        }
                        inner
                    }
                    _ => return Err(unsupported(format!("unsupported unary operator: {op}"))),
                };
                Expression::Unary(*op, Box::new(inner))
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
            Expr::Between {
                expr,
                negated,
                low,
                high,
            } => {
                let (value, bounds) =
                    self.comparison_items(expr, [low.as_ref(), high.as_ref()], grouped)?;
                let [low, high]: [Expression; 2] = bounds.try_into().ok().expect("two bounds");
                Expression::Between {
                    low: Box::new(low),
                    high: Box::new(high),
                    value: Box::new(value),
                    negated: *negated,
                }
            }
            Expr::InList {
                expr,
                list,
                negated,
            } if !list.is_empty() => {
                let (value, list) = self.comparison_items(expr, list, grouped)?;
                Expression::InList {
                    value: Box::new(value),
                    list,
                    negated: *negated,
                }
            }
            Expr::Function(function) => self.function(function, grouped)?,
            Expr::Case {
                operand,
                conditions,
                else_result,
            } => {
                let (compared, tests) = if let Some(expression) = operand {
                    let (value, tests) = self.comparison_items(
                        expression,
                        conditions.iter().map(|case| &case.condition),
                        grouped,
                    )?;
                    (Some(Box::new(value)), tests)
                } else {
                    let tests = conditions
                        .iter()
                        .map(|case| self.predicate(&case.condition, grouped, "CASE"))
                        .collect::<PgWireResult<Vec<_>>>()?;
                    (None, tests)
                };
                let cases = conditions
                    .iter()
                    .zip(tests)
                    .map(|(case, condition)| {
                        Ok((condition, self.expression(&case.result, grouped)?))
                    })
                    .collect::<PgWireResult<Vec<_>>>()?;
                let otherwise = else_result
                    .as_ref()
                    .map(|expression| self.expression(expression, grouped).map(Box::new))
                    .transpose()?;
                let kind = common_type(
                    "CASE",
                    cases
                        .iter()
                        .map(|(_, result)| result)
                        .chain(otherwise.as_deref()),
                )?;
                Expression::Case(compared, cases, otherwise, kind)
            }
            Expr::Cast {
                kind: CastKind::Cast | CastKind::DoubleColon,
                expr,
                data_type,
                format: None,
            } => {
                use sqlparser::ast::{CharacterLength, DataType};
                if let DataType::Varchar(Some(size))
                | DataType::CharVarying(Some(size))
                | DataType::CharacterVarying(Some(size)) = data_type
                {
                    let CharacterLength::IntegerLength {
                        length: length @ 1..=10_485_760,
                        unit: None,
                    } = size
                    else {
                        return Err(unsupported(format!("unsupported cast type: {data_type}")));
                    };
                    return Ok(Expression::Cast(
                        Box::new(self.expression(expr, grouped)?),
                        Type::TEXT,
                        Some(*length as usize),
                    ));
                }
                let datatype = match data_type.to_string().to_lowercase().as_str() {
                    "smallint" | "int2" => Type::INT2,
                    "int" | "integer" | "int4" => Type::INT4,
                    "bigint" | "int8" => Type::INT8,
                    "float" | "float4" | "float8" | "double" | "double precision" | "numeric"
                    | "decimal" => Type::FLOAT8,
                    "text" | "varchar" | "character varying" => Type::TEXT,
                    _ => return Err(unsupported(format!("unsupported cast type: {data_type}"))),
                };
                Expression::Cast(Box::new(self.expression(expr, grouped)?), datatype, None)
            }
            _ => {
                return Err(unsupported(format!(
                    "unsupported HAVING expression: {expr}"
                )))
            }
        })
    }

    /// A literal can take its type from a bound or list item. Bind that
    /// item first and reuse it, even if it is itself a nested predicate.
    fn comparison_items<'a>(
        &mut self,
        expr: &Expr,
        items: impl IntoIterator<Item = &'a Expr>,
        grouped: bool,
    ) -> PgWireResult<(Expression, Vec<Expression>)> {
        let items = items.into_iter().collect::<Vec<_>>();
        let hint = if literal(expr).is_some() {
            items
                .iter()
                .position(|item| literal(item).is_none())
                .or_else(|| {
                    if matches!(literal(expr), Some(Value::SingleQuotedString(_))) {
                        items.iter().position(|item| {
                            matches!(literal(item), Some(Value::Number(..) | Value::Boolean(_)))
                        })
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        let mut bound_hint = None;
        let value = if let Some(index) = hint {
            let other = self.expression(items[index], grouped)?;
            let value = self.compared(expr, items[index], &other, grouped)?;
            bound_hint = Some(other);
            value
        } else {
            self.expression(expr, grouped)?
        };
        let bound = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                if hint == Some(index) {
                    Ok(bound_hint.take().expect("the hint is used once"))
                } else {
                    self.compared(item, expr, &value, grouped)
                }
            })
            .collect::<PgWireResult<Vec<_>>>()?;
        for item in &bound {
            check_comparable(&value, item)?;
        }
        Ok((value, bound))
    }

    /// A comparison's operand. A literal takes the other side's type before
    /// it is read as a number, so text such as `1e999` stays text.
    fn compared(
        &mut self,
        expr: &Expr,
        other: &Expr,
        other_side: &Expression,
        grouped: bool,
    ) -> PgWireResult<Expression> {
        match typed_literal(expr, other, other_side, grouped)? {
            Some(typed) => Ok(typed),
            None => self.expression(expr, grouped),
        }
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
            if let (AggFunc::Sum | AggFunc::Avg, Some(argument)) = (&kind, &argument) {
                let datatype = argument.datatype();
                if datatype != Type::INT8
                    && !is_float(&datatype)
                    && *argument != Expression::Literal(serde_json::Value::Null)
                {
                    return Err(pg_error(
                        "42883",
                        format!(
                            "function {name}({}) does not exist",
                            pg_type_name(&datatype)
                        ),
                    ));
                }
            }
            let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
            if argument.is_none() && args.duplicate_treatment.is_some() {
                return Err(unsupported("COUNT(*) does not accept DISTINCT or ALL"));
            }
            let filter = function
                .filter
                .as_ref()
                .map(|expression| self.predicate(expression, false, "FILTER"))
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
            .collect::<PgWireResult<Vec<_>>>()?;
        if name == "coalesce" {
            let kind = common_type("COALESCE", args.iter())?;
            return Ok(Expression::Coalesce(args, kind));
        }
        let argument = &args[0];
        let datatype = argument.datatype();
        let accepts = match name.as_str() {
            "abs" => datatype == Type::INT8 || is_float(&datatype),
            _ => datatype == Type::TEXT,
        };
        if !accepts && !matches!(argument, Expression::Literal(serde_json::Value::Null)) {
            return Err(pg_error(
                "42883",
                format!(
                    "function {name}({}) does not exist",
                    pg_type_name(&datatype)
                ),
            ));
        }
        Ok(Expression::Scalar(name, args))
    }
}

pub(super) fn peel(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

fn common_type<'a>(
    context: &str,
    expressions: impl Iterator<Item = &'a Expression>,
) -> PgWireResult<Type> {
    let mut kind = None;
    for expression in expressions {
        if matches!(expression, Expression::Literal(serde_json::Value::Null)) {
            continue;
        }
        let next = expression.datatype();
        kind = Some(match kind {
            None => next,
            Some(current) if current == next => current,
            Some(current)
                if (current == Type::INT8 || is_float(&current))
                    && (next == Type::INT8 || is_float(&next)) =>
            {
                Type::FLOAT8
            }
            _ => {
                return Err(pg_error(
                    "42804",
                    format!("{context} result types cannot be matched"),
                ))
            }
        });
    }
    Ok(kind.unwrap_or(Type::TEXT))
}

/// The literal under parentheses and signs.
fn literal(mut expr: &Expr) -> Option<&Value> {
    loop {
        match expr {
            Expr::Nested(inner) => expr = inner,
            Expr::UnaryOp {
                op: UnaryOperator::Plus | UnaryOperator::Minus,
                expr: inner,
            } => expr = inner,
            Expr::Value(value) => return Some(&value.value),
            _ => return None,
        }
    }
}

fn check_comparable(left: &Expression, right: &Expression) -> PgWireResult<()> {
    let a = left.datatype();
    let b = right.datatype();
    let numeric = |kind: &Type| *kind == Type::INT8 || is_float(kind);
    let unknown = |expr: &Expression| matches!(expr, Expression::Literal(serde_json::Value::Null));
    if a == b || (numeric(&a) && numeric(&b)) || unknown(left) || unknown(right) {
        Ok(())
    } else {
        Err(pg_error("42804", "values cannot be compared".into()))
    }
}

/// A literal compared with a typed value, read as that type by the rules a
/// plain WHERE uses. Parameters arrive as such literals. HAVING refuses text
/// that does not parse while binding, so an empty input refuses it as well.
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
        (Some(Value::SingleQuotedString(text)), _, Type::TIMESTAMPTZ)
            if matches!(peel(expr), Expr::Value(_)) =>
        {
            return Ok(Some(Expression::Timestamp(super::value::instant(text)?)));
        }
        (Some(Value::SingleQuotedString(_)), _, Type::BOOL) => ScalarKind::NillableBool,
        (Some(Value::SingleQuotedString(_)), _, Type::INT8) => ScalarKind::NillableInt,
        (Some(Value::SingleQuotedString(_)), _, Type::FLOAT4 | Type::FLOAT8) => {
            ScalarKind::NillableFloat64
        }
        (Some(Value::Number(..)), None, Type::TEXT) => ScalarKind::NillableString,
        _ => return Ok(None),
    };
    match literal_as(expr, kind) {
        Err(_) if grouped => Err(pg_error("42804", "values cannot be compared".into())),
        typed => typed.map(Some),
    }
}

fn literal_as(expr: &Expr, kind: ScalarKind) -> PgWireResult<Expression> {
    let text = typed_graphql_value(expr, Some(&kind)).map_err(translation_error)?;
    serde_json::from_str(&text)
        .map(Expression::Literal)
        .map_err(|_| unsupported(format!("invalid literal: {text}")))
}

/// A numeric literal under parentheses and signs, and whether it is negated.
fn signed_number(expr: &Expr) -> Option<(bool, &str)> {
    match peel(expr) {
        Expr::UnaryOp {
            op: UnaryOperator::Plus,
            expr,
        } => signed_number(expr),
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => signed_number(expr).map(|(minus, text)| (!minus, text)),
        Expr::Value(value) => match &value.value {
            Value::Number(text, _) => Some((false, text)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{parse_statement, unwrap_query};
    use pgwire::error::PgWireError;
    use serde_json::json;
    use sqlparser::ast::{SelectItem, Statement};

    fn parse(sql: &str) -> Expr {
        let Some(Statement::Query(query)) =
            parse_statement(&format!("SELECT {sql} FROM T HAVING TRUE")).unwrap()
        else {
            panic!("expected a query");
        };
        let sqlparser::ast::SetExpr::Select(select) = unwrap_query(&query).body.as_ref() else {
            panic!("expected a SELECT");
        };
        let [SelectItem::UnnamedExpr(expr)] = select.projection.as_slice() else {
            panic!("expected one expression");
        };
        expr.clone()
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.compound_predicates")]
    fn nested_predicates_keep_sql_null_semantics() {
        let mut nested = "TRUE".to_owned();
        for _ in 0..18 {
            nested = format!("(({nested}) BETWEEN FALSE AND TRUE) IN (TRUE, FALSE)");
        }
        for (sql, expected) in [
            (nested.as_str(), json!(true)),
            ("1 BETWEEN NULL AND 0", json!(false)),
            ("1 NOT BETWEEN NULL AND 2", json!(null)),
            ("1 NOT BETWEEN 2 AND NULL", json!(true)),
            ("1 IN (NULL, 1)", json!(true)),
            ("1 NOT IN (NULL, 2)", json!(null)),
            ("NULL IN (1, 2)", json!(null)),
        ] {
            let expr = parse(sql);
            for describe in [true, false] {
                let mut binder = Binder::new(&[], None, describe);
                let bound = binder.predicate(&expr, true, "HAVING").unwrap();
                assert_eq!(bound.evaluate(&[], &[], &[]).unwrap(), expected, "{sql}");
            }
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.postgres.aggregate.having")]
    fn predicates_and_result_types_are_checked_before_reading_rows() {
        for describe in [true, false] {
            let mut binder = Binder::new(&[], None, describe);
            for (sql, signature) in [
                ("LOWER(42)", "lower(bigint)"),
                ("UPPER(false)", "upper(boolean)"),
                ("ABS(CAST(42 AS TEXT))", "abs(text)"),
            ] {
                let Err(PgWireError::UserError(error)) = binder.expression(&parse(sql), true)
                else {
                    panic!("expected {signature} to fail during binding");
                };
                assert_eq!(error.code, "42883");
                assert_eq!(
                    error.message,
                    format!("function {signature} does not exist")
                );
            }
            let invalid = [
                (
                    binder.predicate(&parse("1"), false, "WHERE"),
                    "argument of WHERE must be type boolean",
                ),
                (
                    binder.expression(&parse("COUNT(*) FILTER (WHERE 1)"), true),
                    "argument of FILTER must be type boolean",
                ),
                (
                    binder.expression(&parse("+'oops'"), true),
                    "unary sign requires a numeric operand",
                ),
                (
                    binder.expression(&parse("COALESCE('oops', 1)"), true),
                    "COALESCE result types cannot be matched",
                ),
                (
                    binder.expression(&parse("CASE WHEN TRUE THEN 1 ELSE 'oops' END"), true),
                    "CASE result types cannot be matched",
                ),
            ];
            for (result, message) in invalid {
                let Err(PgWireError::UserError(error)) = result else {
                    panic!("expected {message}");
                };
                assert_eq!(error.code, "42804");
                assert_eq!(error.message, message);
            }
            for (sql, kind, expected) in [
                ("LOWER(NULL)", Type::TEXT, json!(null)),
                ("UPPER('abc')", Type::TEXT, json!("ABC")),
                ("ABS(-2)", Type::INT8, json!(2)),
                ("+NULL", Type::INT8, json!(null)),
                ("+1", Type::INT8, json!(1)),
                ("COALESCE(NULL, 1, 2.5)", Type::FLOAT8, json!(1.0)),
                (
                    "CASE WHEN TRUE THEN 1 ELSE 2.5 END",
                    Type::FLOAT8,
                    json!(1.0),
                ),
                (
                    "CASE WHEN NULL THEN 1 ELSE NULL END",
                    Type::INT8,
                    json!(null),
                ),
            ] {
                let bound = binder.expression(&parse(sql), true).unwrap();
                assert_eq!(bound.datatype(), kind, "{sql}");
                assert_eq!(bound.evaluate(&[], &[], &[]).unwrap(), expected, "{sql}");
            }
        }
    }
}
