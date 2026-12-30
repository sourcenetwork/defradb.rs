use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, connect, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct IndexName;

impl Action for IndexName {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), Migration(edge.clone()))))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.index_name")]
fn named_index_replay_preserves_the_original_owner() {
    testo::action::execute::<State, IndexName, IndexName>(
        State::default(),
        &[ActionInstance::Sync(IndexName)],
    );
}

struct Migration(edge::Edge);

const CATALOG: &str = "SELECT schemaname, tablename, indexname FROM pg_indexes WHERE schemaname = 'public' ORDER BY indexname";

fn entry(table: &str, name: &str) -> Vec<Option<String>> {
    ["public", table, name]
        .into_iter()
        .map(|s| Some(s.to_owned()))
        .collect()
}

impl Session for Migration {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Stores (code TEXT, label TEXT)").await?;
        sql(&mut client, "CREATE TABLE Products (code TEXT)").await?;
        sql(&mut client, "CREATE INDEX by_code ON Stores (code)").await?;
        for query in [
            "CREATE INDEX IF NOT EXISTS by_code ON Stores (code)",
            "CREATE INDEX IF NOT EXISTS by_code ON Stores (label)",
            "CREATE INDEX IF NOT EXISTS by_code ON Products (code)",
        ] {
            sql(&mut client, query).await?;
            assert_eq!(
                sql(&mut client, CATALOG).await?.rows,
                [entry("Stores", "by_code")],
                "{query}"
            );
        }
        for query in [
            "CREATE INDEX by_code ON Stores (code)",
            "CREATE INDEX by_code ON Products (code)",
        ] {
            assert_error(
                sql(&mut client, query).await,
                query,
                "42P07",
                r#"relation "by_code" already exists"#,
            );
            assert_eq!(
                sql(&mut client, CATALOG).await?.rows,
                [entry("Stores", "by_code")],
                "{query}"
            );
        }
        sql(
            &mut client,
            "CREATE INDEX IF NOT EXISTS other ON Products (code)",
        )
        .await?;
        let mut peer = connect(&self.0, client.peer_addr()?).await?;
        let left = "CREATE INDEX race ON Stores (code)";
        let right = "CREATE INDEX race ON Products (code)";
        let (a, b) = futures::join!(sql(&mut client, left), sql(&mut peer, right));
        let (owner, loser, query) = if a.is_ok() {
            ("Stores", b, right)
        } else {
            b?;
            ("Products", a, left)
        };
        assert_error(loser, query, "42P07", r#"relation "race" already exists"#);
        assert_eq!(
            sql(&mut peer, CATALOG).await?.rows,
            [
                entry("Stores", "by_code"),
                entry("Products", "other"),
                entry(owner, "race")
            ]
        );
        Ok(())
    }
}
