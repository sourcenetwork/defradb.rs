use std::ops::Range;

use sqlparser::ast::{FromTable, SetExpr, Statement, TableObject};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::{Token, Tokenizer};

use super::{extract_table_name, object_name_to_string};
use crate::error::PgCompatError;

/// Replace `$1`, `$2`, ... with their values. Untouched SQL is copied verbatim.
pub fn substitute_params(sql: &str, params: &[Option<String>]) -> String {
    if params.is_empty() {
        return sql.to_string();
    }

    // A primary-key probe takes text, including numeric relation names.
    // Its Boolean predicates and row bounds also accept quoted bindings.
    // Avoid a second parse on ordinary statements; only the plan decides.
    let primary_key_probe = sql
        .as_bytes()
        .windows(b"regclass".len())
        .any(|part| part.eq_ignore_ascii_case(b"regclass"))
        && super::catalog_shape(sql)
            .is_some_and(|plan| plan.kind == super::CatalogQuery::PkColumns);
    let mut result = String::with_capacity(sql.len());
    let mut copied = 0;
    for span in parameter_spans(sql) {
        let Some(value) = parameter_number(&sql[span.clone()])
            .and_then(|number| params.get(usize::from(number) - 1))
        else {
            continue;
        };
        result.push_str(&sql[copied..span.start]);
        parameter_literal(&mut result, value.as_deref(), primary_key_probe);
        copied = span.end;
    }
    result.push_str(&sql[copied..]);
    result
}

fn parameter_literal(output: &mut String, value: Option<&str>, primary_key_probe: bool) {
    let Some(value) = value else {
        output.push_str("NULL");
        return;
    };
    // Keep numeric bounds numeric, but leave ambiguous text such as `+42`
    // quoted until the destination column is known.
    if !primary_key_probe && bind_as_bare_number(value) {
        // Keep the two minus tokens in -$1 from forming a line comment.
        if value.starts_with('-') && output.ends_with('-') {
            output.push(' ');
        }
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

pub(crate) fn statement_table(stmt: &Statement) -> Option<String> {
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

/// Only emit numeric tokens whose spelling survives substitution, never a
/// bare identifier like `NaN`.
fn bind_as_bare_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    // A leading plus is significant text, e.g. an international phone number.
    let start = usize::from(bytes.first() == Some(&b'-'));
    let mut seen_digit = false;
    let mut seen_point = false;
    let mut seen_exponent = false;
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'0'..=b'9' => seen_digit = true,
            b'.' if !seen_point && !seen_exponent => seen_point = true,
            b'e' | b'E' if seen_digit && !seen_exponent => {
                seen_exponent = true;
                // The exponent needs at least one digit after its optional sign.
                let mut next = index + 1;
                if matches!(bytes.get(next), Some(b'+' | b'-')) {
                    next += 1;
                }
                if !matches!(bytes.get(next), Some(b'0'..=b'9')) {
                    return false;
                }
                index = next - 1;
            }
            _ => return false,
        }
        index += 1;
    }
    seen_digit
}

pub(crate) fn extract_table_from_set_expr(body: &SetExpr) -> Option<String> {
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

const TRANSACTION_COMMANDS: [&[u8]; 5] = [b"ABORT", b"BEGIN", b"COMMIT", b"ROLLBACK", b"START"];

fn may_be_transaction_control(sql: &str) -> bool {
    let sql = sql.trim_start_matches(|character: char| character.is_ascii_whitespace());
    if sql.starts_with("--") || sql.starts_with("/*") {
        return true;
    }
    let bytes = sql.as_bytes();
    TRANSACTION_COMMANDS.iter().any(|command| {
        bytes.len() >= command.len()
            && bytes[..command.len()].eq_ignore_ascii_case(command)
            && !bytes
                .get(command.len())
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    })
}

fn may_be_abort(sql: &str) -> bool {
    let sql = sql.trim_start_matches(|character: char| character.is_ascii_whitespace());
    if sql.starts_with("--") || sql.starts_with("/*") {
        return true;
    }
    let bytes = sql.as_bytes();
    bytes.len() >= b"ABORT".len()
        && bytes[..b"ABORT".len()].eq_ignore_ascii_case(b"ABORT")
        && !bytes
            .get(b"ABORT".len())
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

fn command_tokens(sql: &str) -> Option<Vec<Token>> {
    Tokenizer::new(&PostgreSqlDialect {}, sql)
        .tokenize()
        .ok()
        .map(|tokens| {
            tokens
                .into_iter()
                .filter(|token| !matches!(token, Token::Whitespace(_)))
                .collect()
        })
}

fn unquoted_keyword(token: &Token) -> Option<Keyword> {
    match token {
        Token::Word(word) if word.quote_style.is_none() => Some(word.keyword),
        _ => None,
    }
}

/// Whether tokens after `ABORT` spell PostgreSQL's optional
/// `[WORK | TRANSACTION] [AND [NO] CHAIN] ;` suffix.
fn is_abort_tail(tokens: &[Token]) -> bool {
    let mut index = 0;
    if tokens
        .first()
        .and_then(unquoted_keyword)
        .is_some_and(|keyword| matches!(keyword, Keyword::WORK | Keyword::TRANSACTION))
    {
        index = 1;
    }
    if tokens
        .get(index)
        .and_then(unquoted_keyword)
        .is_some_and(|keyword| keyword == Keyword::AND)
    {
        index += 1;
        if tokens
            .get(index)
            .and_then(unquoted_keyword)
            .is_some_and(|keyword| keyword == Keyword::NO)
        {
            index += 1;
        }
        if tokens.get(index).and_then(unquoted_keyword) != Some(Keyword::CHAIN) {
            return false;
        }
        index += 1;
    }
    match tokens.get(index) {
        None => true,
        Some(Token::SemiColon) => index + 1 == tokens.len(),
        _ => false,
    }
}

/// Check if a SQL string is a transaction control statement.
pub fn is_transaction_control(sql: &str) -> bool {
    if !may_be_transaction_control(sql) {
        return false;
    }
    let Some(tokens) = command_tokens(sql) else {
        return false;
    };
    match tokens.first().and_then(unquoted_keyword) {
        Some(Keyword::ABORT) => is_abort_tail(&tokens[1..]),
        Some(Keyword::BEGIN | Keyword::COMMIT | Keyword::ROLLBACK) => true,
        Some(Keyword::START) => {
            tokens.get(1).and_then(unquoted_keyword) == Some(Keyword::TRANSACTION)
        }
        _ => false,
    }
}

/// Whether `sql` is exactly the top-level `ABORT` transaction command.
pub fn is_abort_transaction(sql: &str) -> bool {
    if !may_be_abort(sql) {
        return false;
    }
    let Some(tokens) = command_tokens(sql) else {
        return false;
    };
    if tokens.first().and_then(unquoted_keyword) != Some(Keyword::ABORT) {
        return false;
    }
    is_abort_tail(&tokens[1..])
}
