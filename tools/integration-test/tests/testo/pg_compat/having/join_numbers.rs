use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{query, rows, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct Numbers;

impl Action for Numbers {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Numbers {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Accounts (id BIGINT, label TEXT, score DOUBLE PRECISION)",
        )
        .await?;
        sql(&mut client, "CREATE TABLE Entries (owner TEXT)").await?;
        // Two neighbours that round to the same double.
        sql(
            &mut client,
            "INSERT INTO Accounts (id, label, score) VALUES \
             (9007199254740992, 'even', 1.5), (9007199254740993, 'odd', 2.5), (3, 'low', 3.5)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Entries (owner) VALUES ('even'), ('odd'), ('low')",
        )
        .await?;
        let from = "FROM Accounts a JOIN Entries e ON a.label = e.owner";
        for (condition, expected) in [
            ("a.id = 9007199254740993", vec!["odd"]),
            ("a.id = 9007199254740993.0", vec!["odd"]),
            ("a.id = 9007199254740992.0", vec!["even"]),
            ("a.id > 9007199254740992.5", vec!["odd"]),
            (
                "a.id < 9007199254740992.5 AND a.id > 2.5",
                vec!["even", "low"],
            ),
            ("a.id < 9223372036854775808", vec!["even", "low", "odd"]),
            ("a.id IN (9007199254740993.0, 3)", vec!["low", "odd"]),
            ("a.id NOT IN (9007199254740993.0, 3)", vec!["even"]),
            ("a.id NOT IN (9007199254740993.0, NULL)", vec![]),
            (
                "a.id BETWEEN 2.5 AND 9007199254740992.0",
                vec!["even", "low"],
            ),
            ("a.id NOT BETWEEN 2.5 AND 9007199254740992.0", vec!["odd"]),
            ("a.score > 1.5", vec!["low", "odd"]),
            ("a.score IN (1.5, 3.5)", vec!["even", "low"]),
        ] {
            let text = format!(
                "SELECT a.label {from} WHERE {condition} \
                 GROUP BY a.label HAVING COUNT(*) > 0 ORDER BY a.label"
            );
            let expected: Vec<_> = expected.iter().map(|label| [Some(*label)]).collect();
            let expected: Vec<_> = expected.iter().map(|row| row.as_slice()).collect();
            rows(&mut client, &text, &expected).await?;
        }
        for column in ["a.id", "a.score"] {
            for literal in ["1e999", "-1e999"] {
                let text = format!(
                    "SELECT a.label {from} WHERE {column} < {literal} \
                     GROUP BY a.label HAVING COUNT(*) > 0"
                );
                let response = query(&mut client, &text).await?;
                assert_eq!(
                    response.error,
                    Some((
                        "22003".into(),
                        format!("numeric value out of range: {literal}")
                    )),
                    "{text}"
                );
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.postgres.group.join.having")]
fn a_joined_where_compares_integers_with_decimals_exactly() {
    testo::action::execute::<State, Numbers, Numbers>(
        State::default(),
        &[ActionInstance::Sync(Numbers)],
    );
}
