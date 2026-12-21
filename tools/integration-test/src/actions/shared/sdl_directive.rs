//! The Rust-only SDL directives a Go node does not know.

/// The `@chunk` directive.
const CHUNK: &str = "@chunk";
/// The `@pieces` directive.
const PIECES: &str = "@pieces";

/// The first `@chunk` or `@pieces` directive `sdl` declares, skipping comments
/// and string literals, or `None` when it declares neither.
pub fn rust_only_directive(sdl: &str) -> Option<&'static str> {
    let bytes = sdl.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => i = comment_end(bytes, i),
            // A BOM is an ignored token in GraphQL too.
            0xef if bytes[i..].starts_with(&[0xef, 0xbb, 0xbf]) => i += 3,
            b'"' if bytes[i..].starts_with(b"\"\"\"") => {
                i += 3;
                while i < bytes.len() {
                    if bytes[i..].starts_with(b"\\\"\"\"") {
                        i += 4;
                    } else if bytes[i..].starts_with(b"\"\"\"") {
                        i += 3;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'@' => {
                // `@` and the name are separate tokens, so whitespace or a
                // comment may sit between them.
                let start = skip_ignored(bytes, i + 1);
                let name_end = bytes[start..]
                    .iter()
                    .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
                    .map_or(bytes.len(), |offset| start + offset);
                match &sdl[start..name_end] {
                    "pieces" => return Some(PIECES),
                    "chunk" => return Some(CHUNK),
                    _ => i = name_end.max(i + 1),
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Where the comment starting at `i` ends: GraphQL ends a line on `\n` or `\r`.
fn comment_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    i
}

/// The first byte from `i` that is not whitespace, a comma or a comment.
fn skip_ignored(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' | b',' => i += 1,
            0xef if bytes[i..].starts_with(&[0xef, 0xbb, 0xbf]) => i += 3,
            b'#' => i = comment_end(bytes, i),
            _ => break,
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directive_in_a_comment_is_not_a_directive() {
        assert_eq!(
            rust_only_directive("# @pieces(min: 64)\ntype Users { name: String }"),
            None
        );
    }

    #[test]
    fn a_directive_in_a_string_is_not_a_directive() {
        assert_eq!(
            rust_only_directive(r#"type Users { name: String @default(value: "@pieces @chunk") }"#),
            None
        );
    }

    #[test]
    fn a_directive_in_a_block_string_is_not_a_directive() {
        assert_eq!(
            rust_only_directive(
                "type Users { name: String @default(value: \"\"\"\n@pieces @chunk\n\"\"\") }"
            ),
            None
        );
    }

    #[test]
    fn a_real_directive_is_found() {
        assert_eq!(
            rust_only_directive("type Users { data: Blob @pieces(min: 64, avg: 128, max: 512) }"),
            Some("@pieces")
        );
        assert_eq!(
            rust_only_directive("type Users { body: String @chunk(size: 10) }"),
            Some("@chunk")
        );
    }

    #[test]
    fn a_directive_may_be_split_from_its_at_sign() {
        assert_eq!(
            rust_only_directive("type A { b: Blob @ pieces(min: 64) }"),
            Some("@pieces")
        );
        assert_eq!(
            rust_only_directive("type A { b: Blob @ # note\n chunk(size: 10) }"),
            Some("@chunk")
        );
    }

    #[test]
    fn a_comment_ends_at_a_carriage_return() {
        assert_eq!(
            rust_only_directive("# comment\rtype A { b: Blob @pieces }"),
            Some("@pieces")
        );
    }

    #[test]
    fn a_bom_between_the_at_sign_and_the_name_is_ignored() {
        assert_eq!(
            rust_only_directive("type A { b: Blob @\u{feff}pieces }"),
            Some("@pieces")
        );
        assert_eq!(
            rust_only_directive("\u{feff}type A { b: Blob @pieces }"),
            Some("@pieces")
        );
    }

    #[test]
    fn a_directive_name_must_end_there() {
        assert_eq!(rust_only_directive("type Users { @piecesX: String }"), None);
    }
}
