use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::super::assert_error;
use super::{rows, run_session, sql, Session, WireError};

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
    const JOIN_MEMORY_BYTES: Option<usize> = Some(128 * 1024);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Labels (bucket INTEGER, label TEXT)",
        )
        .await?;
        let padding = "x".repeat(256);
        let values: Vec<_> = (0..24).map(|i| format!("(1, '{padding}{i}')")).collect();
        sql(
            &mut client,
            &format!(
                "INSERT INTO Labels (bucket, label) VALUES {}",
                values.join(",")
            ),
        )
        .await?;
        let join = "FROM Labels l JOIN Labels r ON l.bucket = r.bucket";
        // The inputs and one group fit.
        let counted = format!("SELECT COUNT(*) {join} HAVING COUNT(*) > 0");
        rows(&mut client, &counted, &[&[Some("576")]]).await?;
        // The same inputs leave no room for a group per pair, even when LIMIT
        // would show one of them.
        let grouped =
            format!("SELECT COUNT(*) {join} GROUP BY l.label, r.label HAVING COUNT(*) > 0 LIMIT 1");
        assert_error(
            sql(&mut client, &grouped).await,
            &grouped,
            "54000",
            "HAVING working memory limit exceeded",
        );
        rows(&mut client, &counted, &[&[Some("576")]]).await?;
        // Now the inputs alone are too large.
        let large = "y".repeat(72 * 1024);
        sql(
            &mut client,
            &format!("INSERT INTO Labels (bucket, label) VALUES (2, '{large}a'), (2, '{large}b')"),
        )
        .await?;
        let wide = format!("SELECT MAX(l.label) {join} HAVING COUNT(*) > 0");
        assert_error(
            sql(&mut client, &wide).await,
            &wide,
            "54000",
            "JOIN working memory limit exceeded",
        );
        let narrowed = format!("SELECT COUNT(*) {join} WHERE l.bucket = 1 HAVING COUNT(*) > 0");
        rows(&mut client, &narrowed, &[&[Some("576")]]).await?;
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.postgres.group.join.having")]
fn joined_inputs_and_groups_share_one_memory_budget() {
    testo::action::execute::<State, Memory, Memory>(
        State::default(),
        &[ActionInstance::Sync(Memory)],
    );
}
