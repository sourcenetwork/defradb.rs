//! Creates through a linked document (`create: author->publish`), as
//! `11-decisions-after-stage-2.md` settles them: the owner of the linked
//! document holds its permissions without a grant (decision 3), and the
//! creating collection's revision decides what is read on the linked document
//! (decision 7).

use relationship_log::{Collection, Context, CreateExpr, RelationRules, ResourceRules, Revision};

use crate::common::{bump, check, evaluate, grant, linked_create, revoke, tuple, Expect, T};

const OWNER: &str = "owner";
const AUTHORS: &str = "authors";
const BOOKS: &str = "books";
const V2: &str = "v2";

/// `publish` on an author reads `publish_by`, and a book is created through
/// its author. Authors are created strongly by `strong` and weakly by `weak`.
fn revision(publish_by: &str) -> Revision {
    let author = ResourceRules::default()
        .relation("publisher", RelationRules::actors().authority())
        .relation("editor", RelationRules::actors().authority())
        .relation("strong", RelationRules::actors().authority())
        .relation("weak", RelationRules::actors())
        .permission("publish", [publish_by])
        .create(CreateExpr::relation("strong"))
        .weak_create(CreateExpr::relation("weak"));
    let book = ResourceRules::default().create(CreateExpr::arrow("author", "publish"));
    Revision::new()
        .resource("author", author)
        .resource("book", book)
}

fn context() -> Context<T> {
    let mut context = Context::new(vec![revision("publisher"), revision("editor")])
        .with_version(V2.to_owned(), 1)
        .expect("version");
    for (id, resource) in [(AUTHORS, "author"), (BOOKS, "book")] {
        context = context
            .with_collection(
                id.to_owned(),
                Collection {
                    owner: OWNER.to_owned(),
                    resource: resource.to_owned(),
                    start: 0,
                },
            )
            .expect("collection");
    }
    context
}

#[test]
fn the_owner_of_a_strongly_created_author_creates_a_book_finally_without_a_grant() {
    let ops = [
        grant("G", OWNER, &[], tuple(AUTHORS, "strong", "a")),
        linked_create("CA", "a", &["G"], "A", AUTHORS, &[]),
        linked_create("CB", "a", &["CA"], "B", BOOKS, &[("author", "A")]),
        linked_create("CX", "x", &["CA"], "X", BOOKS, &[("author", "A")]),
    ];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &["CA", "CB", "G"],
            finals: &["CA", "CB", "G"],
            refused: &["CX"],
            tuples: vec![tuple(AUTHORS, "strong", "a")],
        },
    );
}

#[test]
fn the_owner_of_a_weakly_created_author_creates_a_book_lost_with_it() {
    let ops = [
        grant("G", OWNER, &[], tuple(AUTHORS, "weak", "a")),
        linked_create("CA", "a", &["G"], "A", AUTHORS, &[]),
        linked_create("CB", "a", &["CA"], "B", BOOKS, &[("author", "A")]),
    ];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &["CA", "CB", "G"],
            finals: &["G"],
            refused: &[],
            tuples: vec![tuple(AUTHORS, "weak", "a")],
        },
    );
    let revoked = [
        ops[0].clone(),
        ops[1].clone(),
        ops[2].clone(),
        revoke("R", OWNER, &["G"], tuple(AUTHORS, "weak", "a")),
    ];
    check(
        &evaluate(&revoked, &context()),
        Expect {
            valid: &["G", "R"],
            finals: &["G", "R"],
            refused: &[],
            tuples: vec![],
        },
    );
}

#[test]
fn a_create_through_a_link_reads_the_creating_collections_revision() {
    let ops = [
        grant("G", OWNER, &[], tuple(AUTHORS, "strong", "a")),
        linked_create("CA", "a", &["G"], "A", AUTHORS, &[]),
        grant("P", "a", &["CA"], tuple("A", "publisher", "p")),
        grant("E", "a", &["CA"], tuple("A", "editor", "e")),
        bump("BV", OWNER, &[], BOOKS, V2),
        linked_create(
            "BP",
            "p",
            &["P", "E", "BV"],
            "B1",
            BOOKS,
            &[("author", "A")],
        ),
        linked_create(
            "BE",
            "e",
            &["P", "E", "BV"],
            "B2",
            BOOKS,
            &[("author", "A")],
        ),
        linked_create("OP", "p", &["P", "E"], "B3", BOOKS, &[("author", "A")]),
    ];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &["BE", "BV", "CA", "E", "G", "OP", "P"],
            finals: &["BE", "BV", "CA", "E", "G", "OP", "P"],
            refused: &["BP"],
            tuples: vec![
                tuple(AUTHORS, "strong", "a"),
                tuple("A", "editor", "e"),
                tuple("A", "publisher", "p"),
            ],
        },
    );
}
