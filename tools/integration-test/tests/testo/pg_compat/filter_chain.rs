use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct FilterChain;

impl Action for FilterChain {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.filter_chain")]
fn long_boolean_chains_keep_their_groups() {
    testo::action::execute::<State, FilterChain, FilterChain>(
        State::default(),
        &[ActionInstance::Sync(FilterChain)],
    );
}

impl Session for FilterChain {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Samples (n INTEGER, marker TEXT)").await?;
        sql(
            &mut client,
            "INSERT INTO Samples (n, marker) VALUES (1, 'a'), (25, 'b'), (26, 'c')",
        )
        .await?;
        let chain = |end| {
            (1..=end)
                .map(|k| format!("n = {k}"))
                .collect::<Vec<_>>()
                .join(" OR ")
        };
        for (end, expected) in [
            (24, &["1"][..]),
            (25, &["1", "25"]),
            (51, &["1", "25", "26"]),
        ] {
            let list = (1..=end)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            for predicate in [chain(end), format!("n IN ({list})")] {
                let query = format!("SELECT n FROM Samples WHERE {predicate} ORDER BY n");
                assert_eq!(
                    sql(&mut client, &query).await?.column(),
                    expected,
                    "{query}"
                );
            }
        }
        let over = format!("SELECT n FROM Samples WHERE {}", chain(52));
        assert_error(
            sql(&mut client, &over).await,
            &over,
            "42601",
            "SQL parse error: expression exceeds maximum nesting depth of 50",
        );
        let and = (1..=25)
            .map(|k| format!("n > {k}"))
            .collect::<Vec<_>>()
            .join(" AND ");
        for (predicate, expected) in [
            (and, "26"),
            ("(n = 1 OR n = 25) AND n > 1".to_owned(), "25"),
            (format!("NOT (n = 26 OR ({})) AND n > 0", chain(24)), "25"),
        ] {
            let query = format!("SELECT n FROM Samples WHERE {predicate}");
            assert_eq!(
                sql(&mut client, &query).await?.column(),
                [expected],
                "{query}"
            );
        }
        let update = format!("UPDATE Samples SET marker = 'hit' WHERE {}", chain(25));
        sql(&mut client, &update).await?;
        assert_eq!(
            sql(&mut client, "SELECT marker FROM Samples ORDER BY n")
                .await?
                .column(),
            ["hit", "hit", "c"]
        );
        let delete = format!("DELETE FROM Samples WHERE ({}) AND n > 1", chain(25));
        sql(&mut client, &delete).await?;
        assert_eq!(
            sql(&mut client, "SELECT n FROM Samples ORDER BY n")
                .await?
                .column(),
            ["1", "26"]
        );
        Ok(())
    }
}
