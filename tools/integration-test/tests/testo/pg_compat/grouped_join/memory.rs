use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct Memory;

impl Action for Memory {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        state
            .block_on(edge.spawn(run_session(edge.clone(), ZeroBudget)))
            .unwrap();
    }
}

struct ZeroBudget;

impl Session for ZeroBudget {
    type Output = ();
    const JOIN_MEMORY_BYTES: Option<usize> = Some(0);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Items (n INTEGER)").await?;
        let empty = "SELECT a.n FROM Items a JOIN Items b ON a.n = b.n WHERE a.n = 7";
        assert_error(
            sql(&mut client, empty).await,
            empty,
            "54000",
            "JOIN working memory limit exceeded",
        );
        sql(&mut client, "INSERT INTO Items (n) VALUES (1)").await?;
        let query = "SELECT a.n FROM Items a JOIN Items b ON a.n = b.n";
        assert_error(
            sql(&mut client, query).await,
            query,
            "54000",
            "JOIN working memory limit exceeded",
        );
        assert_eq!(sql(&mut client, "SELECT n FROM Items").await?.rows.len(), 1);
        Ok(())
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
        // Each Labels.* contributes _docID, bucket and label. Even on an
        // empty table the expanded header must fit a signed field count.
        let wide = format!(
            "SELECT {}l.bucket,l.label FROM Labels l JOIN Labels r ON l.bucket = r.bucket",
            "l.*,".repeat(10922)
        );
        assert_error(
            sql(&mut client, &wide).await,
            &wide,
            "54011",
            "too many columns in JOIN result",
        );
        sql(
            &mut client,
            "INSERT INTO Labels (bucket, label) VALUES (NULL, 'orphan')",
        )
        .await?;
        let left = "FROM Labels l LEFT JOIN Labels r ON l.bucket = r.bucket";
        // Check column order and NULLs across a wide projection.
        let wide = format!("SELECT l.label, {}l.label {left}", "r.label,".repeat(6000));
        let page = sql(&mut client, &wide).await?;
        assert_eq!(page.rows.len(), 1);
        let row = &page.rows[0];
        assert_eq!(row.len(), 6002);
        assert_eq!(row[0].as_deref(), Some("orphan"));
        assert!(row[1..6001].iter().all(Option::is_none));
        assert_eq!(row[6001].as_deref(), Some("orphan"));

        // The lookup and retained keys overlap. At 24 bytes per entry,
        // 2 × 1,500 entries need 72,000 bytes; 2 × 3,000 exceed 128 KiB.
        let skipped_group = |width: usize| {
            format!(
                "SELECT COUNT(*) {left} GROUP BY {}l.label OFFSET 1",
                "l.label,".repeat(width - 1)
            )
        };
        let small = skipped_group(1500);
        assert!(sql(&mut client, &small).await?.rows.is_empty());
        let grouped = skipped_group(3000);
        assert_error(
            sql(&mut client, &grouped).await,
            &grouped,
            "54000",
            "JOIN working memory limit exceeded",
        );

        let padding = "x".repeat(256);
        let values = (0..24)
            .map(|i| format!("(1, '{padding}{i}')"))
            .collect::<Vec<_>>()
            .join(",");
        sql(
            &mut client,
            &format!("INSERT INTO Labels (bucket, label) VALUES {values}"),
        )
        .await?;

        // Each value costs 72 KiB after escaping. The wire distinguishes
        // per-request charging from a combined charge, not buffer lifetimes.
        let quoted = "\"".repeat(36 * 1024);
        let join = "SELECT l.label, r.label FROM Labels l JOIN Labels r ON l.bucket = r.bucket";
        let query = format!(
            "{join} WHERE l.label IN ('{quoted}', '{padding}0') \
             AND r.label IN ('{quoted}', '{padding}1')"
        );
        assert_eq!(
            sql(&mut client, &query).await?.rows,
            [[Some(format!("{padding}0")), Some(format!("{padding}1"))]]
        );
        for side in ["l", "r"] {
            let query = format!("{join} WHERE {side}.label IN ('{quoted}', '{quoted}')");
            assert_error(
                sql(&mut client, &query).await,
                &query,
                "54000",
                "JOIN working memory limit exceeded",
            );
        }

        // The same fetched documents and index fit for a single row or group.
        // The full 24 x 24 product exceeds the budget in either encoder.
        for query in [
            "SELECT l.label, r.label FROM Labels l JOIN Labels r ON l.bucket = r.bucket",
            "SELECT l.label, r.label, COUNT(*) FROM Labels l JOIN Labels r \
             ON l.bucket = r.bucket GROUP BY l.label, r.label",
        ] {
            assert_error(
                sql(&mut client, query).await,
                query,
                "54000",
                "JOIN working memory limit exceeded",
            );
            let page = sql(&mut client, &format!("{query} LIMIT 1")).await?;
            assert_eq!(page.rows.len(), 1);
            for value in &page.rows[0][..2] {
                assert!(value.as_ref().unwrap().starts_with(&padding));
            }
        }

        // The request and the row fit separately, but not while fetching.
        // A NULL key means there is no matching right input or output row
        // that could independently cause the same refusal.
        sql(
            &mut client,
            "CREATE TABLE Payloads (bucket INTEGER, tag TEXT, body TEXT)",
        )
        .await?;
        sql(
            &mut client,
            &format!(
                "INSERT INTO Payloads (bucket, tag, body) VALUES (NULL, 'hit', '{}')",
                "x".repeat(96 * 1024)
            ),
        )
        .await?;
        let fetch = "SELECT p.body FROM Payloads p JOIN Labels l ON p.bucket = l.bucket";
        let small = format!("{fetch} WHERE p.tag = 'hit' LIMIT 1");
        assert!(sql(&mut client, &small).await?.rows.is_empty());
        let overlap = format!(
            "{fetch} WHERE p.tag IN ('hit', '{}') LIMIT 1",
            "y".repeat(48 * 1024)
        );
        assert_error(
            sql(&mut client, &overlap).await,
            &overlap,
            "54000",
            "JOIN working memory limit exceeded",
        );

        // A failed input fetch must not retain the transaction's budget.
        sql(&mut client, "BEGIN").await?;
        let large = "x".repeat(72 * 1024);
        sql(
            &mut client,
            &format!("INSERT INTO Labels (bucket, label) VALUES (2, '{large}a'), (2, '{large}b')"),
        )
        .await?;
        assert_eq!(
            sql(&mut client, "SELECT label FROM Labels WHERE bucket = 2")
                .await?
                .rows
                .len(),
            2
        );
        let query = "SELECT l.label FROM Labels l JOIN Labels r ON l.bucket = r.bucket LIMIT 1";
        assert_error(
            sql(&mut client, query).await,
            query,
            "54000",
            "JOIN working memory limit exceeded",
        );
        sql(&mut client, "ROLLBACK").await?;
        assert_eq!(sql(&mut client, query).await?.rows.len(), 1);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn joins_bound_each_statements_working_memory() {
    testo::action::execute::<State, Memory, Memory>(
        State::default(),
        &[ActionInstance::Sync(Memory)],
    );
}
