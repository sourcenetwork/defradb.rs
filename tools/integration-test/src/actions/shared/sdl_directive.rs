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
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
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
                let name_end = bytes[i + 1..]
                    .iter()
                    .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
                    .map_or(bytes.len(), |offset| i + 1 + offset);
                let name = &sdl[i..name_end];
                if name == PIECES {
                    return Some(PIECES);
                }
                if name == CHUNK {
                    return Some(CHUNK);
                }
                i = name_end;
            }
            _ => i += 1,
        }
    }
    None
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
    fn a_directive_name_must_end_there() {
        assert_eq!(rust_only_directive("type Users { @piecesX: String }"), None);
    }
}
