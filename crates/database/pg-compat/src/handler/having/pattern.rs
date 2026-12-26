use pgwire::error::PgWireResult;

use super::super::pg_error;

pub(super) fn escape_char(escape: Option<&str>) -> PgWireResult<Option<char>> {
    let mut escapes = escape.unwrap_or("\\").chars();
    let escape = escapes.next();
    if escapes.next().is_some() {
        return Err(pg_error("22025", "invalid escape string".into()));
    }
    Ok(escape)
}

pub(super) fn matches(
    value: &str,
    pattern: &str,
    escape: Option<char>,
    insensitive: bool,
) -> PgWireResult<bool> {
    let mut chars = pattern.chars();
    let mut tokens = Vec::with_capacity(pattern.len());
    while let Some(ch) = chars.next() {
        tokens.push(match ch {
            c if Some(c) == escape => Token::Literal(chars.next().ok_or_else(|| {
                pg_error(
                    "22025",
                    "LIKE pattern must not end with escape character".into(),
                )
            })?),
            '%' => Token::Many,
            '_' => Token::One,
            c => Token::Literal(c),
        });
    }
    // Only the last percent needs a retry position. Each retry consumes one character.
    let mut text = value.chars().peekable();
    let mut rest = tokens.as_slice();
    let mut retry = None;
    while let Some(&ch) = text.peek() {
        match rest {
            [Token::Many, tail @ ..] => {
                retry = Some((tail, text.clone()));
                rest = tail;
                continue;
            }
            [Token::One, tail @ ..] => rest = tail,
            [Token::Literal(c), tail @ ..]
                if *c == ch || (insensitive && c.to_lowercase().eq(ch.to_lowercase())) =>
            {
                rest = tail
            }
            _ => {
                let Some((tail, cursor)) = &mut retry else {
                    return Ok(false);
                };
                if cursor.next().is_none() {
                    return Ok(false);
                }
                text = cursor.clone();
                rest = tail;
                continue;
            }
        }
        text.next();
    }
    Ok(rest.iter().all(|token| matches!(token, Token::Many)))
}

enum Token {
    Literal(char),
    One,
    Many,
}
