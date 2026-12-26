use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{rows, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct Snapshot;

impl Action for Snapshot {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let http = net::http::Client::new(edge.clone());
        state
            .block_on(edge.spawn(run_session(edge.clone(), SnapshotSession { http })))
            .unwrap();
    }
}

struct SnapshotSession {
    http: net::http::Client,
}

impl Session for SnapshotSession {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        addr: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Persons (id TEXT, name TEXT)").await?;
        sql(
            &mut client,
            "CREATE TABLE Orders (owner TEXT, amount INTEGER)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Persons (id, name) VALUES ('1', 'Alice')",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Orders (owner, amount) VALUES ('1', 10)",
        )
        .await?;
        let text = "SELECT p.name, COUNT(*) FROM Persons p JOIN Orders o ON p.id = o.owner \
                    GROUP BY p.name HAVING COUNT(*) > 0 ORDER BY p.name";
        sql(&mut client, "BEGIN").await?;
        // HTTP commits to both inputs while the transaction is open.
        for (collection, document) in [
            ("Persons", r#"{"id": "2", "name": "Bob"}"#),
            ("Orders", r#"{"owner": "1", "amount": 20}"#),
            ("Orders", r#"{"owner": "2", "amount": 30}"#),
        ] {
            let response = self
                .http
                .post(format!("http://{addr}/api/v0/collections/{collection}"))
                .body(document)
                .send()
                .await
                .unwrap();
            assert!(
                response.status().is_success(),
                "create in {collection} failed: {}",
                response.text().await.unwrap()
            );
        }
        rows(&mut client, text, &[&[Some("Alice"), Some("1")]]).await?;
        sql(&mut client, "ROLLBACK").await?;
        rows(
            &mut client,
            text,
            &[&[Some("Alice"), Some("2")], &[Some("Bob"), Some("1")]],
        )
        .await?;
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.postgres.group.join.having")]
fn a_joined_having_reads_its_inputs_from_one_snapshot() {
    testo::action::execute::<State, Snapshot, Snapshot>(
        State::default(),
        &[ActionInstance::Sync(Snapshot)],
    );
}
