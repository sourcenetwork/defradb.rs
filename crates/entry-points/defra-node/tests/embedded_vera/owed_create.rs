//! A gated create this node admitted, while its Vera deployment does not hold
//! the registration yet: its creator reads and changes the document, nobody
//! else does.

use defra_node::{QueryRequest, QueryResponse};
use identity::Did;

use super::switch_gated::{add, created, library, LIBRARY};
use super::switching::{eventually, vera};
use super::{node, STRANGER};

fn books(reader: &Did) -> QueryRequest {
    QueryRequest::new("query { Book { _docID title } }").with_identity(Some(reader.clone()))
}

fn titles(response: QueryResponse) -> Vec<String> {
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.expect("data")["Book"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["title"].as_str().expect("title").to_owned())
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.vera")]
fn a_creator_reads_its_gated_create_while_vera_is_owed_it() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let node = Box::pin(node(directory.path())).await;
        let owner = Did::new(node.vera_acp().unwrap().self_did().unwrap()).unwrap();
        let stranger = Did::new(STRANGER).unwrap();
        let policy = node
            .vera_acp()
            .unwrap()
            .add_policy(owner.as_str(), LIBRARY, None)
            .await
            .expect("policy");
        node.add_collection(&library(&policy))
            .await
            .expect("collections");
        let author = created(
            node.execute_request(add("Author", r#"name: "Mike""#, &owner))
                .await,
            "Author",
        );
        let nothing_owed = || async {
            node.owed_acp_count().await.expect("owed count").total() == 0
        };
        eventually("the author is registered", nothing_owed).await;

        // The create's own transaction reads the book back and changes it.
        vera(&node).fail_submissions(true);
        let transaction = node.new_txn(false).await.unwrap();
        let book = created(
            transaction
                .execute_request(add(
                    "Book",
                    &format!(r#"title: "Dune", author: "{author}""#),
                    &owner,
                ))
                .await,
            "Book",
        );
        assert_eq!(
            titles(transaction.execute_request(books(&owner)).await),
            ["Dune"]
        );
        assert!(titles(transaction.execute_request(books(&stranger)).await).is_empty());
        let updated = transaction
            .execute_request(
                QueryRequest::new(format!(
                    r#"mutation {{ update_Book(docID: "{book}", input: {{title: "Dune II"}}) {{ _docID }} }}"#
                ))
                .with_identity(Some(owner.clone())),
            )
            .await;
        assert!(!updated.has_errors(), "{:?}", updated.errors);
        transaction.commit().await.expect("commit");

        // Committed, and Vera has not been told of it yet.
        assert_ne!(node.owed_acp_count().await.expect("owed count").total(), 0);
        assert_eq!(titles(node.execute_request(books(&owner)).await), ["Dune II"]);
        assert!(titles(node.execute_request(books(&stranger)).await).is_empty());

        let changed = node.execute_request(
            QueryRequest::new(format!(
                r#"mutation {{ update_Book(docID: "{book}", input: {{title: "Dune III"}}) {{ _docID }} }}"#
            )).with_identity(Some(owner.clone())),
        ).await;
        assert!(!changed.has_errors(), "{:?}", changed.errors);
        assert_eq!(titles(node.execute_request(books(&owner)).await), ["Dune III"]);
        assert!(titles(node.execute_request(books(&stranger)).await).is_empty());
        vera(&node).fail_submissions(false);
        eventually("the book is registered", nothing_owed).await;
        assert_eq!(titles(node.execute_request(books(&owner)).await), ["Dune III"]);
        assert!(titles(node.execute_request(books(&stranger)).await).is_empty());
        node.shutdown().await.expect("shutdown");
    })
    .unwrap();
}
