//! The management graph the relationship log reads, built from a policy.

use acp::policy_shape::{management_revision, Rejection};
use relationship_log::{CreateExpr, CreateRule, RelationRules};

use super::{parsed, LIBRARY, NOTE};

fn sorted(mut rules: RelationRules) -> RelationRules {
    rules.managed_by.sort();
    rules.usersets.sort();
    rules
}

#[test]
fn the_note_policy_gives_managers_usersets_and_authority() {
    let revision = management_revision(&parsed(NOTE)).unwrap();
    let note = &revision.resources["note"];
    assert_eq!(
        sorted(note.relations["writer"].clone()),
        RelationRules::actors()
            .managed_by("admin")
            .userset("group", "member")
    );
    assert_eq!(note.relations["admin"], RelationRules::actors());
    assert_eq!(
        note.relations["finalizer"],
        RelationRules::actors().authority()
    );
    assert!(!note.relations.contains_key("owner"));
    assert_eq!(note.create, CreateRule::Anyone);
    assert_eq!(note.weak_create, None);
    assert!(note.permissions.is_empty());
    assert_eq!(
        revision.resources["group"].relations["member"],
        RelationRules::actors()
    );
}

#[test]
fn the_library_gives_its_creation_permissions_and_what_arrows_read() {
    let policy = format!("{LIBRARY}    weak_create: author->contribute + creator\n");
    let revision = management_revision(&parsed(&policy)).unwrap();
    let book = &revision.resources["book"];
    assert_eq!(
        book.create,
        CreateRule::Expr(CreateExpr::arrow("author", "publish"))
    );
    assert_eq!(
        book.weak_create,
        Some(CreateExpr::Union(vec![
            CreateExpr::arrow("author", "contribute"),
            CreateExpr::relation("creator"),
        ]))
    );
    assert_eq!(
        book.relations["author"],
        RelationRules {
            usersets: vec![("author".into(), String::new())],
            ..RelationRules::default()
        }
    );
    assert!(!book.relations["creator"].authority);
    let author = &revision.resources["author"];
    assert_eq!(author.permissions["publish"], vec!["publisher".to_owned()]);
    assert_eq!(
        author.permissions["contribute"],
        vec!["contributor".to_owned(), "publisher".to_owned()]
    );
    assert!(!author.permissions.contains_key("read"));
    assert!(author.relations["publisher"].authority);
    assert!(!author.relations["contributor"].authority);
    assert_eq!(
        author.relations["contributor"],
        RelationRules::actors().managed_by("editor")
    );
}

#[test]
fn a_userset_of_a_permission_cannot_be_expressed() {
    let error = management_revision(&parsed(
        r#"
name: through
resources:
- name: doc
  relations:
  - name: reader
    types: [actor, doc->read]
  permissions:
  - name: read
    expr: reader
"#,
    ))
    .unwrap_err();
    assert!(matches!(
        error.rejection(),
        Rejection::PermissionUserset { .. }
    ));
}

#[test]
fn an_invalid_policy_gives_no_graph() {
    let broken = NOTE.replace("    expr: finalizer", "    expr: finalizer - reader");
    assert!(matches!(
        management_revision(&parsed(&broken))
            .unwrap_err()
            .rejection(),
        Rejection::NotUnion { .. }
    ));
}

/// The owner of an author holds `publish` on it without a grant, as the
/// engine's discretionary transform gives the owner every permission, so the
/// log built from the policy admits their book under `create: author->publish`.
#[test]
fn the_owner_of_an_author_creates_a_book_through_it() {
    use relationship_log::Operation;
    use relationship_log::{evaluate, Action, Collection, Context, Create, Domain, Link, Log};

    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    struct D;
    impl Domain for D {
        type OpId = &'static str;
        type Actor = &'static str;
        type Object = &'static str;
        type Version = &'static str;
        type BlockId = &'static str;
    }
    let create = |id, author, parents: Vec<&'static str>, object, collection, links| Operation::<D> {
        id,
        author,
        parents,
        action: Action::Create(Create {
            object,
            collection,
            links,
        }),
    };
    let revision = management_revision(&parsed(LIBRARY)).unwrap();
    let collection = |resource: &str| Collection::<D> {
        owner: "root",
        resource: resource.to_owned(),
        start: 0,
    };
    let context = Context::<D>::new(vec![revision])
        .with_collection("authors", collection("author"))
        .unwrap()
        .with_collection("books", collection("book"))
        .unwrap();
    let link = || {
        vec![Link {
            relation: "author".to_owned(),
            object: "A",
        }]
    };
    let log = Log::new(vec![
        create("CA", "a", vec![], "A", "authors", vec![]),
        create("CB", "a", vec!["CA"], "B", "books", link()),
        create("CX", "x", vec!["CA"], "X", "books", link()),
    ])
    .unwrap();
    let evaluation = evaluate(&log, &context).unwrap();
    assert!(evaluation.valid.contains("CB"));
    assert!(evaluation.finals.contains("CB"));
    assert!(evaluation.refused.contains("CX"));
}
