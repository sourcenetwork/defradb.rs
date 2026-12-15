use super::Positions;
use std::sync::Arc;

#[test]
fn input_names_are_lazy_and_reused_within_one_positions_instance() {
    let collections = [Arc::new(schema::CollectionVersion::new(
        "User",
        "user",
        "user",
        vec![],
    ))];
    let mut positions = Positions::new(&collections);
    assert!(positions.input_names.get().is_none());
    assert!(positions.field("Query", "User").is_some());
    assert!(positions.input_names.get().is_none());
    assert!(positions.has_input_type("UserFilterArg"));
    let cached = std::ptr::from_ref(positions.input_names.get().unwrap());
    positions
        .input_names
        .get_mut()
        .unwrap()
        .insert("CachedOnlyMarker".into());
    for _ in 0..128 {
        assert!(positions.has_input_type("Ordering"));
        assert!(positions.has_input_type("CachedOnlyMarker"));
        assert_eq!(
            std::ptr::from_ref(positions.input_names.get().unwrap()),
            cached
        );
    }
}

#[test]
fn input_names_are_not_shared_between_schema_views() {
    let users = [Arc::new(schema::CollectionVersion::new(
        "User",
        "user",
        "user",
        vec![],
    ))];
    let books = [Arc::new(schema::CollectionVersion::new(
        "Book",
        "book",
        "book",
        vec![],
    ))];
    let user_positions = Positions::new(&users);
    let book_positions = Positions::new(&books);
    assert!(user_positions.has_input_type("UserFilterArg"));
    assert!(book_positions.input_names.get().is_none());
    assert!(book_positions.has_input_type("BookFilterArg"));
    assert!(!book_positions.has_input_type("UserFilterArg"));
    assert!(!user_positions.has_input_type("BookFilterArg"));
}
