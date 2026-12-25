use super::parse;

#[test]
fn field_directions_match_go_cli_syntax() {
    for (input, descending) in [
        ("title", false),
        ("title:ASC", false),
        ("title:asc", false),
        ("title:DESC", true),
        ("title:desc", true),
    ] {
        let field = parse(input).unwrap();
        assert_eq!(field.name, "title");
        assert_eq!(field.descending, descending);
    }
}

#[test]
fn malformed_fields_are_not_silently_defaulted() {
    for (input, expected) in [
        (
            "title:BAD",
            "invalid order: expected ASC or DESC. Field: title:BAD",
        ),
        (
            "title:",
            "invalid order: expected ASC or DESC. Field: title:",
        ),
        (
            "title:DESC:extra",
            "invalid or malformed field description. Field: title:DESC:extra",
        ),
    ] {
        assert_eq!(parse(input).unwrap_err().to_string(), expected);
    }
    assert!(parse(":DESC").is_err());
}
