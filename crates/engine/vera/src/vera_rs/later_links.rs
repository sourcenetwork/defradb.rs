//! What Vera's own ACP module answers when an object of a gated resource is
//! linked after its registration. A later relationship through a relation the
//! resource's `create` follows is decided as the create of an object carrying
//! it, as the local engine decides it (`defra.acp.create_gate.link`), so it
//! is refused where a registration would be.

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
fn a_later_link_is_decided_as_a_registration() {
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

    // Registered elsewhere, the book still cannot be linked there later.
    module
        .direct_policy_cmd(&mallory, &policy, register("b2", "mallory"))
        .unwrap();
    let refused = module
        .direct_policy_cmd(
            &mallory,
            &policy,
            PolicyCmd::SetRelationship(filed_under("b2", "alice")),
        )
        .unwrap_err();
    assert!(
        matches!(refused, AcpError::Unauthorized { .. }),
        "{refused:?}"
    );
    assert!(
        !reads(&module, &policy, "alice", "b2"),
        "nothing was linked: the book is not filed under Alice's author"
    );
}
