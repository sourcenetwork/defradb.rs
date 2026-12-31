use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::super::{assert_error, run_session, sql, sql_with_tag, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct ConcurrentIndex;

impl Action for ConcurrentIndex {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for ConcurrentIndex {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        let build = "CREATE INDEX CONCURRENTLY by_n ON Items (n)";
        let indexes =
            "SELECT indexname FROM pg_indexes WHERE schemaname = 'public' ORDER BY indexname";
        sql(&mut client, "CREATE TABLE Items (n INTEGER, label TEXT)").await?;
        sql(&mut client, "CREATE INDEX by_label ON Items (label)").await?;
        sql(&mut client, "BEGIN").await?;
        assert_error(
            sql(&mut client, build).await,
            build,
            "25001",
            "CREATE INDEX CONCURRENTLY cannot run inside a transaction block",
        );
        assert_error(
            sql(&mut client, build).await,
            build,
            "25P02",
            "current transaction is aborted, commands ignored until end of transaction block",
        );
        sql(&mut client, "ROLLBACK").await?;
        assert_eq!(sql(&mut client, indexes).await?.column(), ["by_label"]);

        assert_error(
            sql(&mut client, build).await,
            build,
            "0A000",
            "CREATE INDEX CONCURRENTLY is not supported",
        );
        assert_eq!(sql(&mut client, indexes).await?.column(), ["by_label"]);
        let (_, tag) = sql_with_tag(&mut client, "CREATE INDEX by_n ON Items (n)").await?;
        assert_eq!(tag, b"CREATE INDEX\0");
        assert_eq!(
            sql(&mut client, indexes).await?.column(),
            ["by_label", "by_n"]
        );
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.concurrent_index")]
fn concurrent_index_refusal_leaves_no_catalog_entry() {
    testo::action::execute::<State, ConcurrentIndex, ConcurrentIndex>(
        State::default(),
        &[ActionInstance::Sync(ConcurrentIndex)],
    );
}
