//! In-memory descriptions have not been normalized for storage.
use db::index::{manager::IndexType, IndexManager};
use schema::{
    CollectionVersion, FieldDescription, FieldKind, IndexDescription, IndexKind,
    OrderedIndexDescription,
};

#[test]
#[mantra_macros::req_test("defra.index.ordered_kind")]
fn ordered_dispatch_keeps_the_effective_flag_and_runtime_metadata() {
    let schema = CollectionVersion::new(
        "users",
        "v1",
        "col-users",
        vec![FieldDescription::new(
            "2",
            "name",
            FieldKind::string(),
            schema::CType::LwwRegister,
        )],
    );
    for unique in [true, false] {
        let mut legacy = IndexDescription::new("by_name")
            .with_field("name", true)
            .as_auto_generated();
        legacy.id = 7;
        legacy.unique = unique;
        let mut explicit = legacy.clone();
        explicit.unique = !unique;
        explicit.kind = Some(IndexKind::Ordered(OrderedIndexDescription { unique }));
        for desc in [legacy, explicit.clone().normalized(), explicit] {
            let direct = IndexType::try_new(1, desc.clone()).unwrap();
            let manager = IndexManager::from_indexes(
                1,
                &schema,
                std::slice::from_ref(&desc),
                &crdt::Crdts::default(),
            )
            .unwrap();
            let mut expected = desc;
            expected.unique = unique;
            for index in [&direct, manager.get_index("by_name").unwrap()] {
                assert!(matches!(
                    (index, unique),
                    (IndexType::Unique(_), true) | (IndexType::Simple(_), false)
                ));
                assert_eq!(index.description(), &expected);
            }
        }
    }
}
