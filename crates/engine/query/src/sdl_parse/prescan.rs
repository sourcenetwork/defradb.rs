//! SDL pre-scanning helpers that run before `graphql_parser::parse_schema`.
//!
//! `graphql_parser` rejects missing field types with a generic syntax error and
//! disallows empty type bodies. These linear-time scanners surface Go-compatible
//! missing-field-type errors and insert a placeholder field into empty type and
//! interface definitions before parsing.

use rapidhash::{HashMapExt, RapidHashMap};

use crate::error::{QueryError, Result};

use super::parser::EMPTY_TYPE_PLACEHOLDER;
use super::word_char::is_word_char;

#[cfg(test)]
#[path = "prescan_tests.rs"]
mod tests;

fn skip_ws(s: &str, idx: usize) -> usize {
    let rest = &s[idx..];
    idx + (rest.len() - rest.trim_start().len())
}

fn take_word(s: &str, idx: usize) -> usize {
    for (offset, ch) in s[idx..].char_indices() {
        if !is_word_char(ch) {
            return idx + offset;
        }
    }
    s.len()
}

fn find_next_type_keyword(s: &str, from: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b't' if bytes[i..].starts_with(b"type") => return Some(i),
            b'i' if bytes[i..].starts_with(b"interface") => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Cached forward finder for a single ASCII delimiter byte.
///
/// Monotonic queries share the last result in O(1) without allocating; if a
/// failed multi-directive header backtracks past `last_query`, all positions
/// are indexed once so worst-case lookups remain O(log n).
struct NextByte<'a> {
    bytes: &'a [u8],
    needle: u8,
    last_query: usize,
    last_found: Option<usize>,
    index: Option<Vec<usize>>,
}

impl<'a> NextByte<'a> {
    fn new(s: &'a str, needle: u8) -> Self {
        Self {
            bytes: s.as_bytes(),
            needle,
            last_query: usize::MAX,
            last_found: None,
            index: None,
        }
    }

    fn find_from(&mut self, from: usize) -> Option<usize> {
        if let Some(positions) = &self.index {
            let slot = positions.partition_point(|&pos| pos < from);
            return positions.get(slot).copied();
        }

        if self.last_query != usize::MAX {
            if from >= self.last_query {
                match self.last_found {
                    None => return None,
                    Some(pos) if from <= pos => return Some(pos),
                    Some(_) => {}
                }
            } else {
                let positions: Vec<usize> = self
                    .bytes
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &b)| (b == self.needle).then_some(i))
                    .collect();
                let slot = positions.partition_point(|&pos| pos < from);
                let result = positions.get(slot).copied();
                self.index = Some(positions);
                return result;
            }
        }

        let found = self.bytes[from..]
            .iter()
            .position(|&b| b == self.needle)
            .map(|rel| from + rel);
        self.last_query = from;
        self.last_found = found;
        found
    }
}

/// Walk zero or more `@name(...)` directives starting at `start_pos` up to the
/// opening `{`, memoizing each visited position (both after `)` and at `@`) so
/// multiple failed headers converging on a shared tail never rescan whitespace
/// or directives quadratically.
fn scan_directives_to_brace(
    s: &str,
    start_pos: usize,
    close_parens: &mut NextByte<'_>,
    directive_tails: &mut RapidHashMap<usize, Option<usize>>,
) -> Option<usize> {
    let mut pos = start_pos;
    let mut visited = Vec::new();
    let mut after_directive = false;

    let result = loop {
        if after_directive {
            if let Some(&cached) = directive_tails.get(&pos) {
                break cached;
            }
            visited.push(pos);
        }
        let ws_end = skip_ws(s, pos);
        if ws_end != pos || !after_directive {
            if let Some(&cached) = directive_tails.get(&ws_end) {
                break cached;
            }
        }
        pos = ws_end;
        if !s[pos..].starts_with('@') {
            break s[pos..].starts_with('{').then_some(pos);
        }
        if visited.last().copied() != Some(pos) {
            visited.push(pos);
        }
        let dir_start = pos + 1;
        let dir_end = take_word(s, dir_start);
        if dir_end == dir_start {
            break None;
        }
        pos = dir_end;
        if s[pos..].starts_with('(') {
            let Some(close_paren) = close_parens.find_from(pos + 1) else {
                break None;
            };
            pos = close_paren + 1;
        }
        after_directive = true;
    };

    for entry in visited {
        directive_tails.insert(entry, result);
    }
    result
}

/// Match a `type` or `interface` declaration header up to its opening `{`,
/// returning the type name and the byte index of `{`.
fn match_type_header<'a>(
    s: &'a str,
    start: usize,
    close_parens: &mut NextByte<'_>,
    directive_tails: &mut RapidHashMap<usize, Option<usize>>,
) -> Option<(&'a str, usize)> {
    let kw_len = if s[start..].starts_with("type") {
        "type".len()
    } else if s[start..].starts_with("interface") {
        "interface".len()
    } else {
        return None;
    };

    let after_kw = start + kw_len;
    let name_start = skip_ws(s, after_kw);
    if name_start == after_kw {
        return None;
    }

    let name_end = take_word(s, name_start);
    if name_end == name_start {
        return None;
    }
    let type_name = &s[name_start..name_end];

    let brace_pos = scan_directives_to_brace(s, name_end, close_parens, directive_tails)?;
    Some((type_name, brace_pos))
}

fn collect_missing_field_types(type_name: &str, body: &str, errors: &mut Vec<String>) {
    let mut idx = 0;

    while idx < body.len() {
        let Some(rel_start) = body[idx..].find(is_word_char) else {
            break;
        };
        let word_start = idx + rel_start;
        let word_end = take_word(body, word_start);
        let after_word_ws = skip_ws(body, word_end);

        if !body[after_word_ws..].starts_with(':') {
            idx = after_word_ws;
            continue;
        }

        let after_colon = after_word_ws + 1;
        let mut ws_end = after_colon;
        let mut has_newline = false;

        for (offset, ch) in body[after_colon..].char_indices() {
            if !ch.is_whitespace() {
                break;
            }
            if ch == '\n' {
                has_newline = true;
            }
            ws_end = after_colon + offset + ch.len_utf8();
        }

        if ws_end == body.len() || has_newline {
            let field_name = &body[word_start..word_end];
            errors.push(format!(
                "field type not specified. Object: {}, Field: {}",
                type_name, field_name
            ));
        }

        idx = ws_end;
    }
}

/// Detect fields with missing type declarations before `graphql_parser` runs.
///
/// Go's custom SDL parser handles `type User { name: }` with a semantic error
/// `"field type not specified. Object: User, Field: name"`. `graphql_parser`
/// rejects this at the syntax level with a generic parse error, so we detect
/// this pattern first and produce Go-compatible error messages.
pub(super) fn detect_missing_field_types(sdl: &str) -> Result<()> {
    let mut errors = Vec::new();
    let mut search_from = 0;
    let mut close_parens = NextByte::new(sdl, b')');
    let mut close_braces = NextByte::new(sdl, b'}');
    let mut directive_tails = RapidHashMap::new();

    while let Some(start) = find_next_type_keyword(sdl, search_from) {
        let Some((type_name, brace_pos)) =
            match_type_header(sdl, start, &mut close_parens, &mut directive_tails)
        else {
            search_from = start + 1;
            continue;
        };
        let body_start = brace_pos + 1;
        let Some(body_end) = close_braces.find_from(body_start) else {
            search_from = start + 1;
            continue;
        };
        collect_missing_field_types(type_name, &sdl[body_start..body_end], &mut errors);
        search_from = body_end + 1;
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(QueryError::parse(errors.join("\n")))
    }
}

/// In a block string only an escaped triple quote is special. In a normal
/// string a backslash shields the next byte, including another backslash.
fn after_string(bytes: &[u8], start: usize) -> usize {
    let block = bytes[start..].starts_with(b"\"\"\"");
    let quotes = if block { 3 } else { 1 };
    let mut i = start + quotes;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if !block => i += 2,
            b'\\' if bytes[i..].starts_with(b"\\\"\"\"") => i += 4,
            b'"' if !block || bytes[i..].starts_with(b"\"\"\"") => return i + quotes,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Insert a placeholder field into empty `type` and `interface` definitions so
/// `graphql_parser` can parse them. Walk forward once: a directive's arguments
/// may themselves contain braces, parentheses, comments and quoted SDL.
pub(super) fn preprocess_empty_types(sdl: &str) -> String {
    enum Header {
        Outside,
        ExpectName,
        ExpectBody,
    }

    let bytes = sdl.as_bytes();
    let mut out = String::with_capacity(sdl.len());
    let mut last_copied = 0;
    let mut depth = 0usize;
    let mut header = Header::Outside;
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                i += sdl[i..].find(['\r', '\n']).unwrap_or(bytes.len() - i);
            }
            b'"' => {
                i = after_string(bytes, i);
                if depth == 0 {
                    header = Header::Outside;
                }
            }
            b'{' if depth == 0 => {
                if matches!(header, Header::ExpectBody) {
                    let end = skip_ws(sdl, i + 1);
                    if bytes.get(end) == Some(&b'}') {
                        out.push_str(&sdl[last_copied..=i]);
                        out.push(' ');
                        out.push_str(EMPTY_TYPE_PLACEHOLDER);
                        out.push_str(": String ");
                        last_copied = end;
                    }
                }
                header = Header::Outside;
                depth = 1;
                i += 1;
            }
            b'{' | b'(' => {
                depth += 1;
                i += 1;
            }
            b'}' | b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ if depth != 0 => i += 1,
            b'@' if matches!(header, Header::ExpectBody) => {
                header = Header::ExpectName;
                i += 1;
            }
            _ => {
                let end = take_word(sdl, i);
                if end == i {
                    let ch = sdl[i..].chars().next().unwrap();
                    if !ch.is_whitespace() {
                        header = Header::Outside;
                    }
                    i += ch.len_utf8();
                } else {
                    header = match header {
                        Header::ExpectName => Header::ExpectBody,
                        _ if matches!(&sdl[i..end], "type" | "interface") => Header::ExpectName,
                        _ => Header::Outside,
                    };
                    i = end;
                }
            }
        }
    }

    out.push_str(&sdl[last_copied..]);
    out
}
