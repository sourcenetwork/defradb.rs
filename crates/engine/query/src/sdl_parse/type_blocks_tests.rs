use super::parser::EMPTY_TYPE_PLACEHOLDER;
use super::type_blocks::{insert_empty_placeholders, missing_field_types, type_blocks};

#[test]
fn finds_type_and_interface_bodies_with_directives() {
    let sdl = r#"
        type User @policy(id: "p") @index(name: "users") {
            name: String
            score: Float @index(vector: {dimensions: 4})
        }
        interface Named @branchable { name: String }
        prototype Ignored {}
    "#;
    let blocks = type_blocks(sdl);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].name, "User");
    assert!(blocks[0]
        .body
        .contains("score: Float @index(vector: {dimensions: 4})"));
    assert_eq!(blocks[1].name, "Named");
    assert_eq!(blocks[1].body.trim(), "name: String");
}

#[test]
fn detects_missing_types_at_line_or_definition_end() {
    let sdl = r#"
        type User {
            name:
            age: Int
            email:   
        }
        interface Empty {
            label:
        }
    "#;
    assert_eq!(
        missing_field_types(sdl),
        vec![("User", "name"), ("User", "email"), ("Empty", "label")]
    );
}

#[test]
fn missing_type_scan_ignores_comments_strings_and_typed_fields() {
    let sdl = r#"
        type User {
            name: String @deprecated(reason: "not:")
            # ignored:
            age: Int
        }
    "#;
    assert!(missing_field_types(sdl).is_empty());
}

#[test]
fn inserts_placeholder_only_into_empty_definitions() {
    let sdl = "type Empty {}\ninterface AlsoEmpty {\n}\ntype Full { name: String }";
    let output = insert_empty_placeholders(sdl, EMPTY_TYPE_PLACEHOLDER);
    assert_eq!(
        output,
        format!(
            "type Empty {{ {EMPTY_TYPE_PLACEHOLDER}: String }}\n\
             interface AlsoEmpty {{ {EMPTY_TYPE_PLACEHOLDER}: String }}\n\
             type Full {{ name: String }}"
        )
    );
}
