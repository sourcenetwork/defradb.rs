use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, prepared::send_requests, read_rows, run_session, send_parse, sql, Session,
    WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct Assignments;

impl Action for Assignments {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let http = net::http::Client::new(edge.clone());
        let run = run_session(edge.clone(), CounterSession { http });
        state.block_on(edge.spawn(run)).unwrap();
    }
}

struct CounterSession {
    http: net::http::Client,
}

impl Session for CounterSession {
    type Output = ();
    const SCHEMA: Option<&'static str> = Some(
        "type Scores {
            item: String
            points: Int @crdt(type: pncounter)
            wins: Int @crdt(type: pcounter)
            total: Int
        }",
    );

    async fn exchange(
        self,
        mut client: TcpStream,
        addr: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "INSERT INTO Scores (item, points, wins, total) VALUES ('hat', 5, 5, 5)",
        )
        .await?;
        let read = "SELECT item, points, wins, total FROM Scores";
        for field in ["points", "wins"] {
            let message = format!("cannot assign to counter column \"{field}\"");
            for query in [
                format!("UPDATE Scores SET {field} = 3 WHERE item = 'hat' RETURNING {field}"),
                format!("UPDATE Scores SET total = 7, {field} = 3"),
                format!(
                    "INSERT INTO Scores (item, total) VALUES ('new', 8), ('hat', 6) \
                    ON CONFLICT (item) DO UPDATE SET total = 7, {field} = 3"
                ),
            ] {
                assert_error(sql(&mut client, &query).await, &query, "0A000", &message);
            }
            let query = format!("UPDATE Scores SET {field} = $1");
            send_parse(&mut client, &query).await?;
            send_requests(
                &mut client,
                &[
                    (b'B', b"\0\0\0\0\0\x01\0\0\0\x013\0\0"),
                    (b'E', b"\0\0\0\0\0"),
                    (b'S', b""),
                ],
            )
            .await?;
            assert_error(read_rows(&mut client).await, &query, "0A000", &message);
            assert_eq!(
                sql(&mut client, read).await?.rows,
                [[
                    Some("hat".into()),
                    Some("5".into()),
                    Some("5".into()),
                    Some("5".into())
                ]]
            );
        }
        for _ in 0..2 {
            sql(&mut client, "UPDATE Scores SET total = 3 WHERE points = 5").await?;
            assert_eq!(
                sql(&mut client, "SELECT total FROM Scores").await?.column(),
                ["3"]
            );
        }
        sql(&mut client, "INSERT INTO Scores (item, wins) VALUES ('hat', 9) ON CONFLICT (item) DO UPDATE SET total = 4").await?;
        assert_eq!(
            sql(&mut client, read).await?.rows,
            [[
                Some("hat".into()),
                Some("5".into()),
                Some("5".into()),
                Some("4".into())
            ]]
        );
        sql(&mut client, "BEGIN").await?;
        // The transaction still sees the counter even after an independent
        // client replaces it with an ordinary register of the same scalar type.
        let collections = format!("http://{addr}/api/v0/collections");
        for request in [
            self.http.delete(format!("{collections}/Scores/truncate")),
            self.http.delete(format!("{collections}?name=Scores")),
            self.http
                .post(collections)
                .body("type Scores { points: Int }"),
        ] {
            let response = request.send().await.unwrap();
            assert!(
                response.status().is_success(),
                "schema replacement failed: {}",
                response.text().await.unwrap()
            );
        }
        let query = "UPDATE Scores SET points = 3";
        assert_error(
            sql(&mut client, query).await,
            query,
            "0A000",
            "cannot assign to counter column \"points\"",
        );
        sql(&mut client, "ROLLBACK").await?;
        sql(&mut client, "INSERT INTO Scores (points) VALUES (5)").await?;
        sql(&mut client, query).await?;
        assert_eq!(
            sql(&mut client, "SELECT points FROM Scores")
                .await?
                .column(),
            ["3"]
        );
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.counter_assignments")]
fn setting_a_counter_cannot_increment_it() {
    testo::action::execute::<State, Assignments, Assignments>(
        State::default(),
        &[ActionInstance::Sync(Assignments)],
    );
}
