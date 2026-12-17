use std::ops::Range;

use sqlparser::ast::{FromTable, SetExpr, Statement, TableObject};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};

use super::{extract_table_name, object_name_to_string};
use crate::error::PgCompatError;

/// Replace `$1`, `$2`, ... placeholders with literal values.
///
/// String values are single-quoted, NULLs become `NULL`, numeric values stay as-is.
pub fn substitute_params(sql: &str, params: &[Option<String>]) -> String {
    if params.is_empty() {
        return sql.to_string();
    }

    let mut result = String::with_capacity(sql.len());
    let mut copied = 0;
    for span in parameter_spans(sql) {
        let Some(value) = parameter_number(&sql[span.clone()])
            .and_then(|number| params.get(usize::from(number) - 1))
        else {
            continue;
        };
        result.push_str(&sql[copied..span.start]);
        append_value(&mut result, value.as_deref());
        copied = span.end;
    }
    result.push_str(&sql[copied..]);
    result
}

fn append_value(output: &mut String, value: Option<&str>) {
    let Some(value) = value else {
        output.push_str("NULL");
        return;
    };
    if value.parse::<f64>().is_ok()
        || value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("false")
    {
        output.push_str(value);
        return;
    }

    output.push('\'');
    for part in value.split_inclusive('\'') {
        output.push_str(part);
        if part.ends_with('\'') {
            output.push('\'');
        }
    }
    output.push('\'');
}

/// The highest positional parameter the SQL text names, which is the number
/// of slots a statement written against it needs; 0 when it names none.
///
/// The scan is lexical and allocates nothing, so a Parse frame near the wire's
/// 1 GiB limit cannot make it materialize tokens: a `$N` inside a string, a
/// quoted identifier, a dollar-quoted body or a comment is skipped, and one
/// after an operator (as in `doc?$1`) is still a placeholder. A number outside
/// `1..=65535`, the range the wire protocol can describe, is an error rather
/// than an arity.
pub fn count_params(sql: &str) -> crate::Result<u16> {
    let mut highest = 0;
    for span in parameter_spans(sql) {
        let number = parameter_number(&sql[span]).ok_or(PgCompatError::InvalidParameterNumber)?;
        highest = highest.max(number);
    }
    Ok(highest)
}

fn parameter_number(placeholder: &str) -> Option<u16> {
    // Six significant digits already exceed 65535. Leading zeros do not
    // count, and an all-zero position leaves no digits to parse.
    let digits = placeholder[1..].trim_start_matches('0');
    if digits.len() > 5 {
        return None;
    }
    digits.parse().ok()
}

/// Parse and Execute must agree on which parts of the original SQL are slots.
fn parameter_spans(sql: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let bytes = sql.as_bytes();
    let mut index = 0;
    std::iter::from_fn(move || {
        while index < bytes.len() {
            match bytes[index] {
                b'E' | b'e' if bytes.get(index + 1) == Some(&b'\'') => {
                    index = skip_quoted(bytes, index + 1, true);
                }
                b'\'' => index = skip_quoted(bytes, index, false),
                b'"' => index = skip_quoted(bytes, index, false),
                b'-' if bytes.get(index + 1) == Some(&b'-') => {
                    index = skip_to_newline(bytes, index);
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    skip_block_comment(bytes, &mut index)
                }
                b'$' => {
                    if let Some(end) = dollar_quote_end(bytes, index) {
                        index = end;
                        continue;
                    }
                    let start = index;
                    index += 1;
                    while index < bytes.len() && bytes[index].is_ascii_digit() {
                        index += 1;
                    }
                    if index > start + 1 {
                        return Some(start..index);
                    }
                }
                // Consume the whole identifier, including any internal `$`.
                // A closing dollar quote, unlike an identifier, ends a token.
                byte if is_identifier_byte(byte) => {
                    index += 1;
                    while index < bytes.len() && is_identifier_byte(bytes[index]) {
                        index += 1;
                    }
                }
                _ => index += 1,
            }
        }
        None
    })
}

/// PostgreSQL accepts every non-ASCII byte, including combining marks.
fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte >= 0x80
}

/// The index past the string or identifier that opens at `open`.
fn skip_quoted(bytes: &[u8], open: usize, escapes: bool) -> usize {
    let mut index = open + 1;
    while index < bytes.len() {
        if escapes && bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == bytes[open] {
            // A doubled quote is an escaped quote, not the end.
            if bytes.get(index + 1) == Some(&bytes[open]) {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

/// The index past the line comment that opens at `open`: a bare carriage
/// return ends it too, as the tokenizer treats it as a line break.
fn skip_to_newline(bytes: &[u8], open: usize) -> usize {
    match bytes[open..]
        .iter()
        .position(|byte| *byte == b'\n' || *byte == b'\r')
    {
        Some(offset) => open + offset + 1,
        None => bytes.len(),
    }
}

/// Advance `index` past the block comment that opens at `*index`. Rust and
/// PostgreSQL nest them, so `/* a /* b */ c */` is one comment.
fn skip_block_comment(bytes: &[u8], index: &mut usize) {
    let mut depth = 0usize;
    while *index < bytes.len() {
        if bytes[*index] == b'/' && bytes.get(*index + 1) == Some(&b'*') {
            depth += 1;
            *index += 2;
            continue;
        }
        if bytes[*index] == b'*' && bytes.get(*index + 1) == Some(&b'/') {
            depth -= 1;
            *index += 2;
            if depth == 0 {
                return;
            }
            continue;
        }
        *index += 1;
    }
}

/// The index past the dollar-quoted body that opens at `open` — `$tag$…$tag$`
/// — or `None` when the `$` does not start a quoted body.
fn dollar_quote_end(bytes: &[u8], open: usize) -> Option<usize> {
    let mut tag_end = open + 1;
    if bytes.get(tag_end) == Some(&b'$') {
        tag_end += 1;
    } else {
        // A dollar tag follows identifier rules except that `$` closes it
        // and a digit cannot start it.
        let first = *bytes.get(tag_end)?;
        if !is_identifier_byte(first) || first.is_ascii_digit() {
            return None;
        }
        tag_end += 1;
        while *bytes.get(tag_end)? != b'$' {
            if !is_identifier_byte(bytes[tag_end]) {
                return None;
            }
            tag_end += 1;
        }
        tag_end += 1;
    }
    let tag = &bytes[open..tag_end];
    let mut index = tag_end;
    while index + tag.len() <= bytes.len() {
        if &bytes[index..index + tag.len()] == tag {
            return Some(index + tag.len());
        }
        index += 1;
    }
    Some(bytes.len())
}

/// Extract the table name from a SQL string (for describe responses).
///
/// Returns the first table referenced in FROM or INTO clauses.
pub fn extract_table_from_sql(sql: &str) -> Option<String> {
    extract_table_from_statement(&first_statement(sql)?)
}

pub(crate) fn first_statement(sql: &str) -> Option<Statement> {
    Parser::parse_sql(&PostgreSqlDialect {}, sql)
        .ok()?
        .into_iter()
        .next()
}

pub(crate) fn extract_table_from_statement(stmt: &Statement) -> Option<String> {
    match stmt {
        Statement::Query(query) => extract_table_from_set_expr(query.body.as_ref()),
        Statement::Insert(insert) => match &insert.table {
            TableObject::TableName(name) => Some(object_name_to_string(name)),
            _ => None,
        },
        Statement::Update { table, .. } => extract_table_name(&table.relation).ok(),
        Statement::Delete(delete) => {
            let tables = match &delete.from {
                FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
            };
            tables
                .first()
                .and_then(|t| extract_table_name(&t.relation).ok())
        }
        _ => None,
    }
}

/// Check if a SQL string is a SELECT query (or has RETURNING clause).
pub fn is_select_or_returning(sql: &str) -> bool {
    let trimmed = sql.trim();
    let upper = trimmed.to_uppercase();
    // Handle parenthesized set operations: (SELECT ...) UNION (SELECT ...)
    let stripped = upper.trim_start_matches('(');
    stripped.starts_with("SELECT") || upper.contains("RETURNING")
}

/// Check if a SQL string references system catalog tables.
///
/// postgres.js sends type discovery queries against pg_catalog on connect.
/// We return empty results for these rather than failing translation.
pub fn is_system_catalog_query(sql: &str) -> bool {
    let lower = sql.to_lowercase();
    lower.contains("pg_catalog")
        || lower.contains("information_schema")
        || lower.contains("current_schema")
        || has_pg_system_table(&lower)
}

/// Check if the query references a Postgres system table (pg_*).
fn has_pg_system_table(lower: &str) -> bool {
    for keyword in ["from ", "join "] {
        for segment in lower.split(keyword).skip(1) {
            let table = segment.split_whitespace().next().unwrap_or("");
            let table = table.trim_matches('"');
            if table.starts_with("pg_") {
                return true;
            }
        }
    }
    false
}

fn extract_table_from_set_expr(body: &SetExpr) -> Option<String> {
    match body {
        SetExpr::Select(select) => select
            .from
            .first()
            .and_then(|f| extract_table_name(&f.relation).ok()),
        SetExpr::SetOperation { left, .. } => extract_table_from_set_expr(left),
        SetExpr::Query(inner) => extract_table_from_set_expr(inner.body.as_ref()),
        _ => None,
    }
}

/// Check if a SQL string is a transaction control statement.
pub fn is_transaction_control(sql: &str) -> bool {
    let upper = sql.trim().to_uppercase();
    upper.starts_with("BEGIN")
        || upper.starts_with("START TRANSACTION")
        || upper.starts_with("COMMIT")
        || upper.starts_with("ROLLBACK")
        || is_abort_transaction(sql)
}

/// Whether `sql` is exactly the top-level `ABORT` transaction command.
pub fn is_abort_transaction(sql: &str) -> bool {
    let Ok(tokens) = Tokenizer::new(&PostgreSqlDialect {}, sql).tokenize() else {
        return false;
    };
    let mut tokens = tokens
        .into_iter()
        .filter(|token| !matches!(token, Token::Whitespace(_)));
    let command = matches!(
        tokens.next(),
        Some(Token::Word(word)) if word.quote_style.is_none() && word.keyword == Keyword::ABORT
    );
    command && matches!(tokens.next(), None | Some(Token::SemiColon)) && tokens.next().is_none()
}
