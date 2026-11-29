//! Reads a Go test's `MultiplierExcludes` field: the multipliers it names and
//! the comment Go writes above it.

/// Go's multipliers that defradb.rs runs, by Go constant name and the
/// `DEFRA_MULTIPLIERS` name they share.
const MULTIPLIERS: &[(&str, &str)] = &[("SecondaryIndex", "secondary-index")];

/// A multiplier a Go test does not run under, and the comment Go gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoExclude {
    pub multiplier: &'static str,
    pub reason: String,
}

/// A test's `MultiplierExcludes` as Go states it.
pub enum Excludes {
    /// The excluded multipliers defradb.rs runs; empty when there are none.
    Listed(Vec<GoExclude>),
    /// Go names its list in a way this reader does not follow; the reason.
    Unresolved(String),
}

/// The defradb.rs multipliers in a `[]string{...}` or `[]multiplier.Name{...}`
/// literal at the start of `value`, or `None` when `value` is not one.
pub fn literal(value: &str) -> Option<Vec<&'static str>> {
    let rest = value
        .strip_prefix("[]string{")
        .or_else(|| value.strip_prefix("[]multiplier.Name{"))?;
    let mut out = Vec::new();
    let mut start = 0;
    for (end, delimiter) in code_bytes(rest).filter(|&(_, byte)| matches!(byte, b',' | b'}')) {
        let item = String::from_utf8(
            source_bytes(&rest[start..end], true)
                .map(|(_, byte)| byte)
                .collect(),
        )
        .ok()?;
        let item = item.trim();
        start = end + 1;
        let found = match (item.strip_prefix("multiplier."), item.strip_prefix('"')) {
            (Some(constant), _) => MULTIPLIERS.iter().find(|(go, _)| *go == constant),
            (_, Some(quoted)) => {
                let name = quoted.trim_end_matches('"');
                MULTIPLIERS.iter().find(|(_, rust)| *rust == name)
            }
            _ => None,
        };
        if let Some((_, rust)) = found {
            if !out.contains(rust) {
                out.push(*rust);
            }
        }
        if delimiter == b'}' {
            return Some(out);
        }
    }
    None
}

/// Bytes outside Go comments and literals, with their source offsets.
pub fn code_bytes(body: &str) -> impl Iterator<Item = (usize, u8)> + '_ {
    source_bytes(body, false)
}

fn source_bytes(body: &str, include_literals: bool) -> impl Iterator<Item = (usize, u8)> + '_ {
    let bytes = body.as_bytes();
    let mut offset = 0;
    let mut literal_end = 0;
    std::iter::from_fn(move || {
        while offset < bytes.len() {
            if offset < literal_end {
                let pos = offset;
                offset += 1;
                return Some((pos, bytes[pos]));
            }
            let tail = &bytes[offset..];
            let len = match tail {
                [b'/', b'/', rest @ ..] => rest
                    .iter()
                    .position(|&byte| byte == b'\n')
                    .map_or(tail.len(), |end| end + 2),
                [b'/', b'*', rest @ ..] => rest
                    .windows(2)
                    .position(|pair| pair == b"*/")
                    .map_or(tail.len(), |end| end + 4),
                [quote @ (b'"' | b'\'' | b'`'), rest @ ..] => {
                    let mut end = 0;
                    while end < rest.len() {
                        let byte = rest[end];
                        end += 1;
                        if byte == *quote {
                            break;
                        }
                        if byte == b'\\' && *quote != b'`' && end < rest.len() {
                            end += 1;
                        }
                    }
                    if include_literals {
                        literal_end = offset + end + 1;
                        continue;
                    }
                    end + 1
                }
                [byte, ..] => {
                    let pos = offset;
                    offset += 1;
                    return Some((pos, *byte));
                }
                [] => break,
            };
            offset += len;
        }
        None
    })
}

pub fn is_code_at(body: &str, at: usize) -> bool {
    code_bytes(body)
        .find(|&(offset, _)| offset >= at)
        .is_some_and(|(offset, _)| offset == at)
}

/// The `//` comment lines right above the line holding byte `at`, joined.
pub fn comment_above(body: &str, at: usize) -> String {
    let start = body[..at].rfind('\n').unwrap_or(0);
    let mut lines: Vec<&str> = Vec::new();
    for line in body[..start].lines().rev() {
        match line.trim().strip_prefix("//") {
            Some(text) => lines.push(text.trim()),
            None => break,
        }
    }
    lines.reverse();
    lines.retain(|line| !line.is_empty());
    lines.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_multipliers_defradb_rs_runs() {
        let value = "[]string{multiplier.SignedDocs, multiplier.SecondaryIndex},\n";
        assert_eq!(literal(value), Some(vec!["secondary-index"]));
        assert_eq!(
            literal("[]string{multiplier.EncryptedDocs}"),
            Some(Vec::new())
        );
    }

    #[test]
    fn reads_a_named_list_with_comments_and_quoted_names() {
        let value = "[]multiplier.Name{\n// multiplier.SecondaryIndex,\n\"secondary-index\",\n},";
        assert_eq!(literal(value), Some(vec!["secondary-index"]));
    }

    #[test]
    fn reads_exclusions_beside_block_comments() {
        let value = "[]string{/* ignore }, */ multiplier.SecondaryIndex, /* ignore */}";
        assert_eq!(literal(value), Some(vec!["secondary-index"]));
    }

    #[test]
    fn a_variable_is_not_a_literal() {
        assert_eq!(literal("branchableCollectionCidExcludes,"), None);
    }

    #[test]
    fn reads_the_comment_above_the_field() {
        let body = "test := TestCase{\n\t\t// Counters cannot be indexed.\n\t\t// https://example/1\n\t\tMultiplierExcludes: []string{},\n";
        let at = body.find("MultiplierExcludes").unwrap();
        assert_eq!(
            comment_above(body, at),
            "Counters cannot be indexed. https://example/1"
        );
        assert!(is_code_at(body, at));
        assert!(!is_code_at("// MultiplierExcludes: x", 3));
    }
    #[test]
    fn ignores_excludes_in_block_comments_and_literals() {
        let body = "/*
MultiplierExcludes: ignored,
*/
`MultiplierExcludes: raw /*`
MultiplierExcludes: active,";
        let positions: Vec<_> = body
            .match_indices("MultiplierExcludes:")
            .map(|(at, _)| at)
            .collect();
        assert!(!is_code_at(body, positions[0]));
        assert!(!is_code_at(body, positions[1]));
        assert!(is_code_at(body, positions[2]));
    }
}
