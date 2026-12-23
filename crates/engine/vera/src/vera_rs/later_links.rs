//! What Vera's own ACP module answers when an object of a gated resource is
//! linked after its registration. A registration is decided by the resource's
//! `create`; a later relationship is decided by the authority over the object
//! alone, so it links the object where a create would be refused. This records
//! that difference from the local engine (`defra.acp.create_gate.link`) for
//! the Vera revision the workspace pins: a revision that decides the link as
//! a create fails here, and changes this test and the requirement with it.

use vera_modules::acp::error::AcpError;
use vera_modules::acp::relationship_values::{object_subject, relationship};
use vera_modules::acp::types::{
    AccessRequest, Actor, Object, Operation, PolicyCmd, PolicyMarshalingType, Relationship,
};
use vera_modules::acp::AcpModule;

const LIBRARY: &str = "name: library
resources:
  - name: author
    relations:
      - name: publisher
    permissions:
      - name: publish
        expr: publisher
  - name: book
    relations:
      - name: author
        types: [author]
    permissions:
      - name: read
        expr: author->publish
    collection:
      create: author->publish
";

fn actor(name: &str) -> Actor {
    serde_json::from_value(format!("did:key:{name}").into()).unwrap()
}

fn object(resource: &str, id: &str) -> Object {
    Object {
        resource: resource.into(),
        id: id.into(),
    }
}

fn filed_under(book: &str, author: &str) -> Relationship {
    relationship("book", book, "author", object_subject("author", author))
}

fn reads(module: &AcpModule, policy: &str, name: &str, book: &str) -> bool {
    module
        .query_verify_access_request(
            policy,
            &AccessRequest {
                operations: vec![Operation {
                    object: object("book", book),
                    permission: "read".into(),
                }],
                actor: actor(name),
            },
        )
        .unwrap()
}

#[test]
fn a_later_link_reaches_a_parent_a_registration_may_not() {
    let mut module = AcpModule::new();
    let policy = module
        .create_policy(
            &actor("librarian").0,
            LIBRARY,
            PolicyMarshalingType::ShortYaml,
            Default::default(),
        )
        .unwrap()
        .policy
        .id
        .to_string();
    for name in ["alice", "mallory"] {
        module
            .direct_policy_cmd(
                &actor(name).0,
                &policy,
                PolicyCmd::RegisterObject(object("author", name)),
            )
            .unwrap();
    }
    let register = |book: &str, author: &str| PolicyCmd::RegisterObjectWithRelationships {
        object: object("book", book),
        relationships: vec![filed_under(book, author)],
    };
    let mallory = actor("mallory").0;

    // The gate holds at registration.
    let refused = module
        .direct_policy_cmd(&mallory, &policy, register("b1", "alice"))
        .unwrap_err();
    assert!(
        matches!(refused, AcpError::CreateNotAuthorized { .. }),
        "{refused:?}"
    );

    // The same link is taken once the book is registered elsewhere.
    module
        .direct_policy_cmd(&mallory, &policy, register("b2", "mallory"))
        .unwrap();
    assert!(!reads(&module, &policy, "alice", "b2"));
    module
        .direct_policy_cmd(
            &mallory,
            &policy,
            PolicyCmd::SetRelationship(filed_under("b2", "alice")),
        )
        .expect("the owner of the book links it to another's author");
    assert!(
        reads(&module, &policy, "alice", "b2"),
        "the link is followed: the book is filed under Alice's author"
    );
}
