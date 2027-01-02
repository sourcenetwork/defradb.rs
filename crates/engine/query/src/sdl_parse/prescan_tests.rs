use proptest::prelude::*;

use super::*;

#[test]
fn detect_missing_field_types_accepts_valid_sdl() {
    let sdl = r#"
        type User @policy(id: "p1", resource: "users") @branchable {
            name: String
            age: Int @index
            tags: [String!]!
        }
        interface Node {
            id: ID
        }
    "#;
    assert!(detect_missing_field_types(sdl).is_ok());
}

#[test]
fn detect_missing_field_types_single_inline_and_multiline() {
    let err = detect_missing_field_types("type User { name: }").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: name"
    );

    let err = detect_missing_field_types("type User {\n  name:\n  age: Int\n}").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: name"
    );

    let err =
        detect_missing_field_types("type User {\r\n  name:   \r\n  age: Int\r\n}").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: name"
    );
}

#[test]
fn detect_missing_field_types_multiple_fields_and_types_with_directives() {
    let sdl = r#"
        type Author @materialized(if: false) @policy(id: "abc", resource: "author") {
            first:
            middle: String
            last :
        }
        interface Book @branchable {
            title:
        }
    "#;
    let err = detect_missing_field_types(sdl).unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: Author, Field: first\n\
         field type not specified. Object: Author, Field: last\n\
         field type not specified. Object: Book, Field: title"
    );
}

#[test]
fn detect_missing_field_types_comments_and_nested_braces() {
    assert!(detect_missing_field_types("type User { name: # String\n }").is_ok());

    let err = detect_missing_field_types("type Outer { type Inner { field: } }").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: Outer, Field: field"
    );
}

#[test]
fn detect_missing_field_types_backtracks_past_non_matching_headers() {
    let sdl = "type not_a_block type User { name: }";
    let err = detect_missing_field_types(sdl).unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: name"
    );

    let sdl = "type Outer @dir(type Inner { name: }) { trailing: String";
    let err = detect_missing_field_types(sdl).unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: Inner, Field: name"
    );

    let sdl = "type Outer @dir1(type Inner { name: }) @dir2(x) invalid";
    let err = detect_missing_field_types(sdl).unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: Inner, Field: name"
    );

    let sdl = "type Bad @dir(unclosed type Good { field: }";
    let err = detect_missing_field_types(sdl).unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: Good, Field: field"
    );
}

#[test]
fn detect_missing_field_types_unicode_and_edge_cases() {
    let err = detect_missing_field_types("type Café { prénom:\u{00A0}}").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: Café, Field: prénom"
    );

    // Non-decimal Unicode numerals (such as `²` or `½`) are not word characters.
    assert!(detect_missing_field_types("type Room {\n  # Area in m²:\n  area: Float\n}").is_ok());
    assert!(detect_missing_field_types("type Recipe {\n  # Add ½:\n  cups: Float\n}").is_ok());

    // Non-ASCII decimal digits (`Nd`), combining marks (`Mn`), connector
    // punctuation (`Pc`), and join controls are Unicode word characters.
    let err = detect_missing_field_types("type User { name٣: }").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: name٣"
    );

    let err = detect_missing_field_types("type Cafe\u{0301} { pre\u{0301}nom: }").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: Cafe\u{0301}, Field: pre\u{0301}nom"
    );

    let err = detect_missing_field_types("type User { a‿b: }").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: a‿b"
    );

    let err = detect_missing_field_types("type User { a:: b: }").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: b"
    );

    let err = detect_missing_field_types("type User {\n  name\n  :\n  age: Int\n}").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: name"
    );

    assert!(detect_missing_field_types("type Broken { name:").is_ok());
    assert!(detect_missing_field_types("type Empty {}").is_ok());
}

#[test]
fn detect_missing_field_types_without_leading_word_boundary() {
    let err = detect_missing_field_types("prefix_type User { name: }").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: name"
    );

    let err = detect_missing_field_types("type User { a: } b: Int").unwrap_err();
    assert_eq!(
        err.to_string(),
        "parse error: field type not specified. Object: User, Field: a"
    );
}

#[test]
fn preprocess_empty_types_basic_and_directives() {
    let placeholder = EMPTY_TYPE_PLACEHOLDER;

    assert_eq!(
        preprocess_empty_types("type Empty {}"),
        format!("type Empty {{ {placeholder}: String }}")
    );
    assert_eq!(
        preprocess_empty_types("type Empty{}"),
        format!("type Empty{{ {placeholder}: String }}")
    );
    assert_eq!(
        preprocess_empty_types("interface Empty {\n  \t \r\n}"),
        format!("interface Empty {{ {placeholder}: String }}")
    );
    assert_eq!(
        preprocess_empty_types(r#"type Empty @branchable @policy(id: "1", resource: "r") { }"#),
        format!(
            r#"type Empty @branchable @policy(id: "1", resource: "r") {{ {placeholder}: String }}"#
        )
    );
}

#[test]
fn preprocess_empty_types_multiple_and_non_empty_unchanged() {
    let placeholder = EMPTY_TYPE_PLACEHOLDER;

    let sdl = "type A {}\ntype B { id: ID }\ninterface C {   }\n";
    let expected = format!(
        "type A {{ {placeholder}: String }}\n\
         type B {{ id: ID }}\n\
         interface C {{ {placeholder}: String }}\n"
    );
    assert_eq!(preprocess_empty_types(sdl), expected);

    let non_empty = "type User { name: String }";
    assert_eq!(preprocess_empty_types(non_empty), non_empty);
}

#[test]
fn preprocess_empty_types_respects_word_boundary() {
    let placeholder = EMPTY_TYPE_PLACEHOLDER;

    assert_eq!(preprocess_empty_types("mytype Empty {}"), "mytype Empty {}");
    assert_eq!(
        preprocess_empty_types("subinterface Empty {}"),
        "subinterface Empty {}"
    );
    assert_eq!(
        preprocess_empty_types("cafétype Empty {}"),
        "cafétype Empty {}"
    );
    // Unicode `\w` characters (`Nd`, `Mn`, `Pc`, `Join_Control`) block `\b` and form words.
    let policy_with_arabic_digit =
        r#"type User @policy(id: "p1", resource: "٣type Empty {}") { name: String }"#;
    assert_eq!(
        preprocess_empty_types(policy_with_arabic_digit),
        policy_with_arabic_digit
    );
    assert_eq!(
        preprocess_empty_types("type User٣ { }"),
        format!("type User٣ {{ {placeholder}: String }}")
    );
    assert_eq!(
        preprocess_empty_types("e\u{0301}type Empty {}"),
        "e\u{0301}type Empty {}"
    );
    assert_eq!(
        preprocess_empty_types("type A‿B {}"),
        format!("type A‿B {{ {placeholder}: String }}")
    );
    assert_eq!(
        preprocess_empty_types("\u{200C}type Empty {}"),
        "\u{200C}type Empty {}"
    );
    assert_eq!(
        preprocess_empty_types("\u{200D}type Empty {}"),
        "\u{200D}type Empty {}"
    );
    assert_eq!(
        preprocess_empty_types("²type Empty {}"),
        format!("²type Empty {{ {placeholder}: String }}")
    );
    assert_eq!(preprocess_empty_types("type T² {}"), "type T² {}");

    assert_eq!(
        preprocess_empty_types("}type Empty {}"),
        format!("}}type Empty {{ {placeholder}: String }}")
    );
}

#[test]
fn preprocess_empty_types_nested_comments_and_unicode() {
    let placeholder = EMPTY_TYPE_PLACEHOLDER;

    for text in [
        "type Outer { type Inner {} }",
        "type Outer @d1(type Inner {}) @d2(x) invalid",
        "# type Empty {}",
        r#""type Note {}" "#,
        r#""""interface I {}""""#,
    ] {
        assert_eq!(preprocess_empty_types(text), text);
    }

    let with_comment = "type A { # comment\n }";
    assert_eq!(preprocess_empty_types(with_comment), with_comment);

    assert_eq!(
        preprocess_empty_types("type 日本語 {\u{00A0}}"),
        format!("type 日本語 {{ {placeholder}: String }}")
    );

    let malformed = "type A @dir(unclosed {} type B @ {}";
    assert_eq!(preprocess_empty_types(malformed), malformed);
}

#[test]
fn preprocess_empty_types_preserves_escaped_delimiters() {
    let placeholder = EMPTY_TYPE_PLACEHOLDER;
    let prefix = concat!(
        "# \"\"\" type Fake {} 𝄞\r",
        r#""café \" type Note {} \\""#,
        "\n",
        r#""""漢字 \""" interface I {} # """"#,
        "\n",
        "type # interface NotReal {} \"\n",
        r#"A @policy(id: ") {} type Fake {}", resource: "résumé") "#,
    );
    assert_eq!(
        preprocess_empty_types(&format!("{prefix}{{}}interface B{{}}")),
        format!("{prefix}{{ {placeholder}: String }}interface B{{ {placeholder}: String }}")
    );

    for unfinished in [
        r#""type Note {}"#,
        r#""""interface I {}"#,
        "\"trailing backslash\\",
    ] {
        assert_eq!(preprocess_empty_types(unfinished), unfinished);
    }
}

#[test]
fn prescan_handles_large_adversarial_inputs_without_quadratic_blowup() {
    let repeated_types = "type ".repeat(20_000);
    assert!(detect_missing_field_types(&repeated_types).is_ok());
    assert_eq!(preprocess_empty_types(&repeated_types), repeated_types);

    let unclosed_directives = "type A @d(".repeat(10_000);
    assert!(detect_missing_field_types(&unclosed_directives).is_ok());
    assert_eq!(
        preprocess_empty_types(&unclosed_directives),
        unclosed_directives
    );

    let unclosed_braces = "type A { ".repeat(10_000);
    assert!(detect_missing_field_types(&unclosed_braces).is_ok());
    assert_eq!(preprocess_empty_types(&unclosed_braces), unclosed_braces);

    let nested_backtrack = format!("{})))", "type A @d(".repeat(5_000));
    assert!(detect_missing_field_types(&nested_backtrack).is_ok());
    assert_eq!(preprocess_empty_types(&nested_backtrack), nested_backtrack);

    let shared_directive_tail = format!(
        "{}){} invalid",
        "type A @d(".repeat(5_000),
        " @d".repeat(5_000)
    );
    assert!(detect_missing_field_types(&shared_directive_tail).is_ok());
    assert_eq!(
        preprocess_empty_types(&shared_directive_tail),
        shared_directive_tail
    );

    let shared_ws_after_paren = format!("{}){}x", "type A @d(".repeat(16_000), " ".repeat(16_000));
    assert!(detect_missing_field_types(&shared_ws_after_paren).is_ok());
    assert_eq!(
        preprocess_empty_types(&shared_ws_after_paren),
        shared_ws_after_paren
    );

    let shared_brace_ws_open = format!("{}){{{}x", "type A @d(".repeat(16_000), " ".repeat(16_000));
    assert!(detect_missing_field_types(&shared_brace_ws_open).is_ok());
    assert_eq!(
        preprocess_empty_types(&shared_brace_ws_open),
        shared_brace_ws_open
    );

    let shared_brace_ws_closed = format!(
        "{}){{{}x}}",
        "type A @d(".repeat(16_000),
        " ".repeat(16_000)
    );
    assert!(detect_missing_field_types(&shared_brace_ws_closed).is_ok());
    assert_eq!(
        preprocess_empty_types(&shared_brace_ws_closed),
        shared_brace_ws_closed
    );
}

proptest! {
    #[test]
    fn prescan_never_panics_and_empty_rewrite_is_idempotent(sdl in any::<String>()) {
        let _ = detect_missing_field_types(&sdl);
        let once = preprocess_empty_types(&sdl);
        let twice = preprocess_empty_types(&once);
        prop_assert_eq!(once, twice);
    }

    #[test]
    fn prescan_on_sdl_token_soup_is_idempotent(
        tokens in proptest::collection::vec(
            prop_oneof![
                Just("type"),
                Just("interface"),
                Just("User"),
                Just("name"),
                Just("String"),
                Just("@dir"),
                Just("@policy(id: \"1\")"),
                Just("("),
                Just(")"),
                Just("{"),
                Just("}"),
                Just(":"),
                Just(" "),
                Just("\n"),
                Just("#"),
                Just("²"),
                Just("é"),
            ],
            0..80,
        )
    ) {
        let sdl = tokens.concat();
        let _ = detect_missing_field_types(&sdl);
        let once = preprocess_empty_types(&sdl);
        let twice = preprocess_empty_types(&once);
        prop_assert_eq!(once, twice);
    }
}
