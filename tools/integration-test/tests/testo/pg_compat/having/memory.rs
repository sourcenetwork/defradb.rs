use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::super::assert_error;
use super::{rows, run_session, sql, Session, WireError};

const EXCEEDED: &str = "HAVING working memory limit exceeded";

#[derive(Clone, Copy, Debug, Serialize)]
struct Memory;

impl Action for Memory {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Memory {
    type Output = ();
    const JOIN_MEMORY_BYTES: Option<usize> = Some(1024 * 1024);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Notes (n INTEGER, parity INTEGER, body TEXT)",
        )
        .await?;
        // Three pages, and about 1.4 MiB of text: more than one statement
        // may hold, but never held at once.
        let body = "x".repeat(600);
        for chunk in 0..24 {
            let values: Vec<_> = (chunk * 100..(chunk + 1) * 100)
                .map(|n| format!("({n}, {}, '{n}{body}')", n % 2))
                .collect();
            let insert = format!(
                "INSERT INTO Notes (n, parity, body) VALUES {}",
                values.join(",")
            );
            sql(&mut client, &insert).await?;
        }
        rows(
            &mut client,
            "SELECT COUNT(*), SUM(n), MIN(n), MAX(n) FROM Notes HAVING COUNT(*) = 2400",
            &[&[Some("2400"), Some("2878800"), Some("0"), Some("2399")]],
        )
        .await?;
        rows(
            &mut client,
            "SELECT parity, COUNT(*) FROM Notes GROUP BY parity HAVING COUNT(*) > 1 ORDER BY parity",
            &[
                &[Some("0"), Some("1200")],
                &[Some("1"), Some("1200")],
            ],
        )
        .await?;
        // Both groups straddle a page boundary in index order.
        sql(&mut client, "CREATE INDEX parity_idx ON Notes (parity)").await?;
        rows(
            &mut client,
            "SELECT parity, COUNT(*) FROM Notes GROUP BY parity HAVING COUNT(*) > 1 ORDER BY parity",
            &[
                &[Some("0"), Some("1200")],
                &[Some("1"), Some("1200")],
            ],
        )
        .await?;
        rows(
            &mut client,
            "SELECT parity, COUNT(*) FROM Notes WHERE parity = 1 GROUP BY parity HAVING COUNT(*) > 1",
            &[&[Some("1"), Some("1200")]],
        )
        .await?;
        let largest = format!("9{body}");
        rows(
            &mut client,
            "SELECT MAX(body) FROM Notes HAVING COUNT(*) = 2400",
            &[&[Some(largest.as_str())]],
        )
        .await?;
        // State that grows with the collection is refused, not kept, even
        // when LIMIT would show one row of it.
        for query in [
            "SELECT body FROM Notes GROUP BY body HAVING COUNT(*) > 0 LIMIT 1",
            "SELECT COUNT(DISTINCT body) FROM Notes HAVING COUNT(*) > 0",
        ] {
            assert_error(sql(&mut client, query).await, query, "54000", EXCEEDED);
        }
        rows(
            &mut client,
            "SELECT COUNT(*) FROM Notes HAVING COUNT(*) > 0",
            &[&[Some("2400")]],
        )
        .await?;
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.postgres.aggregate.having.memory")]
fn having_pages_its_input_and_bounds_its_groups() {
    testo::action::execute::<State, Memory, Memory>(
        State::default(),
        &[ActionInstance::Sync(Memory)],
    );
}
