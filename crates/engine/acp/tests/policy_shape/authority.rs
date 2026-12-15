//! Constraint 3: authority relations are owner-only and take only actors, or
//! usersets of owner-only, actors-only relations.

use super::{accepted, refusal, LIBRARY, NOTE};

fn note_finalizer(declaration: &str) -> String {
    NOTE.replace(
        "  - name: finalizer\n    types: [actor]\n",
        &format!("  - name: finalizer\n{declaration}"),
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_managed_finalizer_is_refused() {
    let error = refusal(&NOTE.replace(
        "    manages: [writer, reader]",
        "    manages: [writer, reader, finalizer]",
    ));
    assert!(
        error.contains(
            "authority relation 'note.finalizer' (read by note.finalize) must not be managed by another relation, but 'note.admin' manages it"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_finalizer_without_types_is_refused() {
    let error = refusal(&note_finalizer(""));
    assert!(
        error.contains(
            "authority relation 'note.finalizer' (read by note.finalize) must accept only actors and usersets of owner-only relations, but it declares no types, so it accepts any subject"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_finalizer_that_takes_an_object_is_refused() {
    let error = refusal(&note_finalizer("    types: [actor, group]\n"));
    assert!(
        error.contains("(read by note.finalize) must accept only actors and usersets of owner-only relations, but it accepts 'group'"),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_finalizer_through_an_owner_only_group_is_accepted() {
    accepted(&note_finalizer(
        "    types: [actor, group->member, actor:individual]\n",
    ));
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_finalizer_through_a_managed_group_is_refused() {
    let policy = note_finalizer("    types: [actor, group->member]\n").replace(
        "  - name: member\n    types: [actor]\n",
        "  - name: member\n    types: [actor]\n  - name: admin\n    types: [actor]\n    manages: [member]\n",
    );
    let error = refusal(&policy);
    assert!(
        error.contains(
            "authority relation 'note.finalizer' (read by note.finalize) accepts 'group->member', but 'group.member' is managed by 'group.admin'"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_finalizer_through_an_open_group_is_refused() {
    let policy = note_finalizer("    types: [actor, group->member]\n").replace(
        "  - name: member\n    types: [actor]\n",
        "  - name: member\n    types: [actor, group->member]\n",
    );
    let error = refusal(&policy);
    assert!(
        error.contains(
            "authority relation 'note.finalizer' (read by note.finalize) accepts 'group->member', but 'group.member' accepts subjects other than actors"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_relation_a_create_arrow_reads_is_an_authority_relation() {
    let error = refusal(&LIBRARY.replace(
        "    manages: [contributor]",
        "    manages: [contributor, publisher]",
    ));
    assert!(
        error.contains(
            "authority relation 'author.publisher' (read by author.publish, which the collection create of 'book' reads) must not be managed by another relation, but 'author.editor' manages it"
        ),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn a_relation_create_names_is_an_authority_relation() {
    let policy = LIBRARY
        .replace("    create: author->publish", "    create: creator")
        .replace(
            "  - name: creator\n    types: [actor]\n",
            "  - name: creator\n    types: [actor]\n  - name: curator\n    types: [actor]\n    manages: [creator]\n",
        );
    let error = refusal(&policy);
    assert!(
        error.contains(
            "authority relation 'book.creator' (read by the collection create of 'book') must not be managed by another relation, but 'book.curator' manages it"
        ),
        "{error}"
    );
    accepted(&LIBRARY.replace(
        "    create: author->publish",
        "    create: creator + author->publish",
    ));
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.authority")]
fn the_relation_an_arrow_follows_is_not_an_authority_relation() {
    let policy = LIBRARY.replace(
        "  - name: creator\n    types: [actor]\n",
        "  - name: creator\n    types: [actor]\n    manages: [author]\n",
    );
    accepted(&policy);
}
