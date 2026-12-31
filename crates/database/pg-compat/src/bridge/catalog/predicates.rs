use std::borrow::Cow;

use sqlparser::ast::{Expr, UnaryOperator, Value};

use super::{
    bind::{bound_any, readable_slot},
    source::Source,
    CatalogQuery, Cell, CellKind,
};

pub(super) fn string_literal(expr: &Expr) -> Option<&str> {
    match super::peel_nested(expr) {
        Expr::Value(sqlparser::ast::ValueWithSpan {
            value: sqlparser::ast::Value::SingleQuotedString(s),
            ..
        }) => Some(s),
        _ => None,
    }
}

pub(super) fn conjuncts(expr: &Expr) -> Vec<&Expr> {
    fn walk<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
        let expr = super::peel_nested(expr);
        match expr {
            Expr::BinaryOp {
                left,
                op: sqlparser::ast::BinaryOperator::And,
                right,
            } => {
                walk(left, out);
                walk(right, out);
            }
            _ => out.push(expr),
        }
    }
    let mut parts = Vec::new();
    walk(expr, &mut parts);
    parts
}

/// The `WHERE` conjuncts bound to slots, and the table a `::regclass` literal
/// names when the statement compares one.
type BoundPredicates = (Vec<(String, Cell)>, Option<String>, bool);

/// The `WHERE` conjuncts, bound and typed. A bare boolean column is a
/// requirement that the column is true.
pub(super) fn equalities_of(
    kind: CatalogQuery,
    select: &sqlparser::ast::Select,
    sources: &[Source],
    shape_only: bool,
) -> Option<BoundPredicates> {
    let Some(selection) = &select.selection else {
        return (kind != CatalogQuery::PkColumns).then_some((Vec::new(), None, false));
    };
    let mut equalities = Vec::new();
    let mut regclass = None;
    let mut saw_regclass = false;
    let mut primary = false;
    let mut excludes_all = false;
    for part in conjuncts(selection) {
        // The virtual namespace is public and all collection kinds are r/v/m.
        // Fold only predicates whose result is known over that entire domain.
        if let Expr::InList {
            expr,
            list,
            negated,
        } = part
        {
            let (slot, _) = bound_any(expr, sources)?;
            // Each distinct parameter can supply at most one missing kind.
            let mut parameters = [0usize; 3];
            let mut distinct = 0;
            let mut public = false;
            let mut kinds = [false; 3];
            for item in list {
                let item = super::peel_nested(item);
                if let Expr::Value(sqlparser::ast::ValueWithSpan {
                    value: Value::Placeholder(name),
                    ..
                }) = item
                {
                    if !shape_only {
                        return None;
                    }
                    let index = name
                        .strip_prefix('$')?
                        .parse::<usize>()
                        .ok()?
                        .checked_sub(1)?;
                    if distinct < parameters.len() && !parameters[..distinct].contains(&index) {
                        parameters[distinct] = index;
                        distinct += 1;
                    }
                    continue;
                }
                // Substitution may emit numeric-looking text as a number.
                // Interpret it at the text slot just as equality does.
                match text_literal(item)?.as_ref() {
                    "public" => public = true,
                    "r" => kinds[0] = true,
                    "v" => kinds[1] = true,
                    "m" => kinds[2] = true,
                    _ => {}
                }
            }
            if kind == CatalogQuery::Relations
                && slot == "pg_class.relkind"
                && !negated
                && kinds.iter().filter(|&&present| !present).count() <= distinct
            {
                continue;
            }
            if matches!(
                (kind, slot.as_str()),
                (CatalogQuery::Namespaces, "pg_namespace.nspname")
                    | (CatalogQuery::InfoSchemaTables, "tables.table_schema")
                    | (CatalogQuery::InfoSchemaColumns, "columns.table_schema")
            ) {
                excludes_all |= distinct == 0 && public == *negated;
                continue;
            }
            return None;
        }
        if let Expr::Like {
            negated: true,
            any: false,
            expr,
            pattern,
            escape_char: None,
        } = part
        {
            if kind == CatalogQuery::Namespaces
                && bound_any(expr, sources)?.0 == "pg_namespace.nspname"
                && matches!(string_literal(pattern), Some("pg_toast%" | "pg_temp_%"))
            {
                continue;
            }
            return None;
        }
        // A bare boolean column (`WHERE i.indisprimary`) selects the rows where
        // it holds.
        if let Some((slot, kind)) = bound_any(part, sources) {
            if kind == CellKind::Bool {
                primary |= slot == "pg_index.indisprimary";
                equalities.push((slot, Cell::Bool(true)));
                continue;
            }
            return None;
        }
        // `column = 'literal'` reads the same as `'literal' = column`.
        let Expr::BinaryOp {
            left,
            op: sqlparser::ast::BinaryOperator::Eq,
            right,
        } = part
        else {
            return None;
        };
        let (left, right) = (super::peel_nested(left), super::peel_nested(right));
        // A `::regclass` literal names the table a `pg_index.indrelid`
        // comparison is about. No other column is a table reference this
        // surface resolves, and two different tables are two proposals.
        let relation = regclass_of(right)
            .map(|name| (left, name))
            .or_else(|| regclass_of(left).map(|name| (right, name)));
        if let Some((column, literal)) = relation {
            let (slot, _) = bound_any(column, sources)?;
            unless_index_indrelid(&slot)?;
            saw_regclass = true;
            if literal.is_empty() {
                // Describe knows the shape; Execute must have a bound value.
                if !shape_only {
                    return None;
                }
            } else if let Some(table) = public_relation(literal) {
                if regclass.as_ref().is_some_and(|previous| previous != &table) {
                    return None;
                }
                regclass = Some(table);
            } else {
                excludes_all = true;
            }
            continue;
        }
        let ((slot, cell_kind), literal) =
            match (bound_any(left, sources), bound_any(right, sources)) {
                (Some(bound), None) => (bound, right),
                (None, Some(bound)) => (bound, left),
                _ => return None,
            };
        // A condition the producer does not carry as a column: the row cannot
        // be compared against it, so the statement is refused.
        if !readable_slot(kind, &slot) {
            return None;
        }
        let value = typed_literal(literal, cell_kind, shape_only)?;
        primary |= slot == "pg_index.indisprimary"
            && (value == Cell::Bool(true) || (shape_only && is_placeholder(literal)));
        equalities.push((slot, value));
    }
    // Describe can defer the values but not the predicates the producer needs.
    if kind == CatalogQuery::PkColumns && (!primary || !saw_regclass) {
        return None;
    }
    Some((equalities, regclass, excludes_all))
}

/// A regclass string contains an identifier, not another SQL expression.
/// Keep the existing exact spelling for bare names, including numeric names.
fn public_relation(literal: &str) -> Option<String> {
    use sqlparser::tokenizer::{Token, Whitespace};

    // A decimal point in a numeric name is not a schema separator.
    if !literal.contains(['.', '"']) || literal.parse::<f64>().is_ok() {
        return Some(literal.to_owned());
    }
    // Let the PostgreSQL lexer handle doubled quotes and dots inside a name.
    let mut tokens = super::super::parser::tokenize(literal)
        .ok()?
        .into_iter()
        .map(|token| token.token)
        .filter(|token| {
            !matches!(
                token,
                Token::Whitespace(Whitespace::Space | Whitespace::Tab | Whitespace::Newline)
            )
        });
    let Token::Word(first) = tokens.next()? else {
        return None;
    };
    match tokens.next() {
        None => Some(first.value),
        Some(Token::Period) => {
            let public = match first.quote_style {
                None => first.value.eq_ignore_ascii_case("public"),
                Some('"') => first.value == "public",
                _ => false,
            };
            let Token::Word(table) = tokens.next()? else {
                return None;
            };
            (public && tokens.next().is_none()).then_some(table.value)
        }
        _ => None,
    }
}

/// Whether `expr` is a parameter placeholder.
pub(super) fn is_placeholder(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Value(sqlparser::ast::ValueWithSpan {
            value: sqlparser::ast::Value::Placeholder(_),
            ..
        })
    )
}

/// Preserve the spelling of numeric-looking text, including a unary sign.
/// List membership can compare the common unsigned and quoted forms in place.
fn text_literal(expr: &Expr) -> Option<Cow<'_, str>> {
    match expr {
        Expr::Value(value) => match &value.value {
            Value::SingleQuotedString(text)
            | Value::DoubleQuotedString(text)
            | Value::Number(text, _) => Some(Cow::Borrowed(text)),
            _ => None,
        },
        Expr::UnaryOp { op, expr } => {
            let sign = match op {
                UnaryOperator::Minus => '-',
                UnaryOperator::Plus => '+',
                _ => return None,
            };
            let Expr::Value(value) = expr.as_ref() else {
                return None;
            };
            let Value::Number(text, _) = &value.value else {
                return None;
            };
            Some(Cow::Owned(format!("{sign}{text}")))
        }
        _ => None,
    }
}

/// The value a literal denotes at a slot declared `kind`, or `None` when the
/// literal is not a value that column can hold.
fn typed_literal(expr: &Expr, kind: CellKind, shape_only: bool) -> Option<Cell> {
    // Only Describe can defer a value. Execute lowers substituted SQL.
    if shape_only && is_placeholder(expr) {
        return Some(Cell::Text(String::new()));
    }
    match kind {
        CellKind::Text => Some(Cell::Text(text_literal(expr)?.into_owned())),
        CellKind::Int => text_literal(expr)?.parse().ok().map(Cell::Int),
        CellKind::Bool => {
            let Expr::Value(value) = expr else {
                return None;
            };
            match &value.value {
                Value::Boolean(value) => Some(Cell::Bool(*value)),
                Value::SingleQuotedString(text) | Value::DoubleQuotedString(text) => {
                    if text == "1"
                        || text.eq_ignore_ascii_case("t")
                        || text.eq_ignore_ascii_case("true")
                    {
                        Some(Cell::Bool(true))
                    } else if text == "0"
                        || text.eq_ignore_ascii_case("f")
                        || text.eq_ignore_ascii_case("false")
                    {
                        Some(Cell::Bool(false))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
    }
}

/// Refuse a `::regclass` comparison unless the column is the one a table
/// reference means: `pg_index.indrelid`.
fn unless_index_indrelid(slot: &str) -> Option<()> {
    (slot == "pg_index.indrelid").then_some(())
}

/// String wrappers accepted by the primary-key probe. Lengths describe
/// the spelling of the cast; the lookup preserves the original name.
fn regclass_text_type(ty: &sqlparser::ast::DataType) -> bool {
    use sqlparser::ast::{CharacterLength, DataType, ObjectNamePart};

    match ty {
        DataType::Text => true,
        DataType::Varchar(size)
        | DataType::Char(size)
        | DataType::Character(size)
        | DataType::CharVarying(size)
        | DataType::CharacterVarying(size) => matches!(
            size,
            None | Some(CharacterLength::IntegerLength {
                length: 1..=4_294_967_295,
                unit: None
            })
        ),
        DataType::Custom(name, modifiers) => {
            let is = |part: &ObjectNamePart, word: &str| {
                part.as_ident().is_some_and(|id| {
                    id.quote_style.is_none() && id.value.eq_ignore_ascii_case(word)
                })
            };
            let ty = match name.0.as_slice() {
                [ty] => ty,
                [schema, ty] if is(schema, "pg_catalog") => ty,
                _ => return false,
            };
            if is(ty, "name") || is(ty, "text") {
                return modifiers.is_empty();
            }
            ["bpchar", "varchar", "char", "character"]
                .iter()
                .any(|word| is(ty, word))
                && (modifiers.is_empty()
                    || matches!(modifiers.as_slice(), [n] if n.parse::<u32>().is_ok_and(|v| v > 0)))
        }
        _ => false,
    }
}

/// The table a `::regclass` literal names.
fn regclass_of(expr: &Expr) -> Option<&str> {
    let Expr::Cast {
        expr, data_type, ..
    } = expr
    else {
        return None;
    };
    if !data_type.to_string().eq_ignore_ascii_case("regclass") {
        return None;
    }
    // A literal may be parenthesized or explicitly typed as text before
    // resolving the relation. No other conversion preserves its meaning here.
    let mut operand = super::peel_nested(expr);
    while let Expr::Cast {
        kind: sqlparser::ast::CastKind::DoubleColon | sqlparser::ast::CastKind::Cast,
        expr: inner,
        data_type,
        format: None,
    } = operand
    {
        if !regclass_text_type(data_type) {
            return None;
        }
        operand = super::peel_nested(inner);
    }
    match operand {
        Expr::Value(sqlparser::ast::ValueWithSpan {
            value:
                Value::SingleQuotedString(table)
                | Value::EscapedStringLiteral(table)
                | Value::NationalStringLiteral(table),
            ..
        }) if !table.is_empty() => Some(table),
        // A `$1::regclass` names its table once the value is bound; the shape
        // has the comparison but not the table.
        Expr::Value(sqlparser::ast::ValueWithSpan {
            value: sqlparser::ast::Value::Placeholder(_),
            ..
        }) => Some(""),
        _ => None,
    }
}
