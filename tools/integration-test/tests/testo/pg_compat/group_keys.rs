use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{read_rows, run_session, send_describe, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct GroupKeys;

impl Action for GroupKeys {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(check_keys(edge.clone())))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.group_key_types")]
fn group_keys_preserve_types_and_values() {
    testo::action::execute::<State, GroupKeys, GroupKeys>(
        State::default(),
        &[ActionInstance::Sync(GroupKeys)],
    );
}

async fn check_keys(edge: edge::Edge) {
    const RATES: &str = "SELECT rate, COUNT(*) FROM Sale GROUP BY rate";
    const MIXED: &str = "SELECT zone, active, COUNT(*) FROM Sale GROUP BY zone, active";
    const ALIASED: &str = "SELECT zone AS z, COUNT(*) FROM Sale GROUP BY zone";
    const REORDERED: &str =
        "SELECT active AS zone, COUNT(*) AS n, zone AS active FROM Sale GROUP BY zone, active";
    const QUERIES: &[&str] = &[
        "CREATE TABLE Sale (item TEXT, rate DOUBLE PRECISION, zone INTEGER, active BOOLEAN)",
        RATES,
        "INSERT INTO Sale (item, rate, zone, active) VALUES \
         ('a', 1.25, 7, true), ('b', 1.25, 7, true), ('c', 2.5, NULL, false)",
        RATES,
        MIXED,
        ALIASED,
        REORDERED,
    ];
    let mut replies = run_session(edge, (QUERIES, &[RATES, MIXED, ALIASED, REORDERED][..]))
        .await
        .into_iter();
    replies.next().unwrap().unwrap();
    let empty = replies.next().unwrap().unwrap();
    assert!(empty.rows.is_empty());
    replies.next().unwrap().unwrap();
    let rates = replies.next().unwrap().unwrap();
    assert_eq!(
        rates.fields,
        [("rate".to_owned(), 701), ("count".to_owned(), 20)]
    );
    assert_eq!(empty.fields, rates.fields);
    let mut pairs: Vec<_> = rates
        .rows
        .iter()
        .map(|row| {
            let rate = row[0].as_deref().unwrap().parse::<f64>().unwrap();
            let count = row[1].as_deref().unwrap().parse::<i64>().unwrap();
            (rate, count)
        })
        .collect();
    pairs.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(pairs, [(1.25, 2), (2.5, 1)]);

    let mut mixed = replies.next().unwrap().unwrap();
    assert_eq!(
        mixed.fields,
        [("zone", 20), ("active", 16), ("count", 20)].map(|(name, oid)| (name.to_owned(), oid))
    );
    mixed.rows.sort_unstable();
    assert_eq!(
        mixed.rows,
        [
            [None, Some("f"), Some("1")],
            [Some("7"), Some("t"), Some("2")]
        ]
        .map(|row| row.map(|cell| cell.map(str::to_owned)))
    );
    let mut aliased = replies.next().unwrap().unwrap();
    assert_eq!(
        aliased.fields,
        [("z".to_owned(), 20), ("count".to_owned(), 20)]
    );
    aliased.rows.sort_unstable();
    assert_eq!(
        aliased.rows,
        [[None, Some("1")], [Some("7"), Some("2")]]
            .map(|row| row.map(|cell| cell.map(str::to_owned)))
    );
    let mut reordered = replies.next().unwrap().unwrap();
    assert_eq!(
        reordered.fields,
        [("zone", 16), ("n", 20), ("active", 20)].map(|(name, oid)| (name.to_owned(), oid))
    );
    reordered.rows.sort_unstable();
    assert_eq!(
        reordered.rows,
        [
            [Some("f"), Some("1"), None],
            [Some("t"), Some("2"), Some("7")]
        ]
        .map(|row| row.map(|cell| cell.map(str::to_owned)))
    );
    for output in [rates, mixed, aliased, reordered] {
        let describe = replies.next().unwrap().unwrap();
        assert_eq!(describe.fields, output.fields);
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Snapshot;

#[test]
#[mantra_macros::req_test("defra.pg_compat.group_key_types")]
fn group_keys_use_the_transaction_schema() {
    testo::action::execute::<State, Snapshot, Snapshot>(
        State::default(),
        &[ActionInstance::Sync(Snapshot)],
    );
}

impl Action for Snapshot {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let http = net::http::Client::new(edge.clone());
        state
            .block_on(edge.spawn(run_session(edge.clone(), Replacement(http))))
            .unwrap();
    }
}

struct Replacement(net::http::Client);

impl Session for Replacement {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        addr: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        const QUERY: &str = "SELECT zone, COUNT(*) FROM Sale GROUP BY zone";
        sql(&mut client, "CREATE TABLE Sale (zone INTEGER)").await?;
        sql(&mut client, "INSERT INTO Sale (zone) VALUES (7)").await?;
        sql(&mut client, "BEGIN").await?;

        // An independent session replaces the same column with a different type.
        let collections = format!("http://{addr}/api/v0/collections");
        for request in [
            self.0.delete(format!("{collections}/Sale/truncate")),
            self.0.delete(format!("{collections}?name=Sale")),
            self.0.post(collections).body("type Sale { zone: Boolean }"),
        ] {
            let response = request.send().await.unwrap();
            assert!(
                response.status().is_success(),
                "{}",
                response.text().await.unwrap()
            );
        }

        send_describe(&mut client, QUERY).await?;
        let description = read_rows(&mut client).await?;
        let result = sql(&mut client, QUERY).await?;
        assert_eq!(
            result.fields,
            [("zone".to_owned(), 20), ("count".to_owned(), 20)]
        );
        assert_eq!(description.fields, result.fields);
        assert_eq!(result.rows, [[Some("7".to_owned()), Some("1".to_owned())]]);
        sql(&mut client, "ROLLBACK").await?;
        let after = sql(&mut client, QUERY).await?;
        assert_eq!(
            after.fields,
            [("zone".to_owned(), 16), ("count".to_owned(), 20)]
        );
        assert!(after.rows.is_empty());
        Ok(())
    }
}
