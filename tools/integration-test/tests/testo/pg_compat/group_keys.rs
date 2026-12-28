use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::run_session;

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
    const QUERIES: &[&str] = &[
        "CREATE TABLE Sale (item TEXT, rate DOUBLE PRECISION, zone INTEGER, active BOOLEAN)",
        RATES,
        "INSERT INTO Sale (item, rate, zone, active) VALUES \
         ('a', 1.25, 7, true), ('b', 1.25, 7, true), ('c', 2.5, NULL, false)",
        RATES,
        MIXED,
    ];
    let mut replies = run_session(edge, (QUERIES, &[RATES, MIXED][..]))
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
    for output in [rates, mixed] {
        let describe = replies.next().unwrap().unwrap();
        let keys = output.fields.len() - 1;
        assert_eq!(describe.fields[..keys], output.fields[..keys]);
    }
}
