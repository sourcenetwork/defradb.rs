use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, read_rows, run_session, send_describe, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct UpdateTargets;

impl Action for UpdateTargets {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for UpdateTargets {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for query in [
            "CREATE TABLE Stock (item TEXT, quantity INTEGER, Quantity INTEGER)",
            "INSERT INTO Stock (item, quantity, Quantity) VALUES ('hat', 8, 9)",
        ] {
            sql(&mut client, query).await?;
        }
        let read = "SELECT item, quantity, Quantity FROM Stock";
        let error = r#"multiple assignments to same column "quantity""#;
        for query in [
            "UPDATE Stock SET quantity = 1, quantity = 2 WHERE item = 'hat' RETURNING quantity",
            r#"UPDATE Stock SET quantity = 1, Quantity = 2, "quantity" = 1 WHERE item = 'absent'"#,
            "INSERT INTO Stock (item, quantity) VALUES ('hat', 11) ON CONFLICT (item) \
             DO UPDATE SET quantity = 3, quantity = 4 RETURNING quantity",
            "INSERT INTO Stock (item, quantity) VALUES ('new', 7), ('hat', 11) ON CONFLICT (item) \
             DO UPDATE SET quantity = 3, Quantity = 5, quantity = 4",
        ] {
            assert_error(sql(&mut client, query).await, query, "42601", error);
            send_describe(&mut client, query).await?;
            assert_error(read_rows(&mut client).await, query, "42601", error);
            assert_eq!(
                sql(&mut client, read).await?.rows,
                [[Some("hat".into()), Some("8".into()), Some("9".into())]],
                "{query}"
            );
        }
        for (query, lower, upper) in [
            (
                "UPDATE Stock SET quantity = 5, Quantity = 6 WHERE item = 'hat'",
                "5",
                "6",
            ),
            (
                "INSERT INTO Stock (item, quantity) VALUES ('hat', 11) ON CONFLICT (item) \
              DO UPDATE SET quantity = 10, Quantity = 12",
                "10",
                "12",
            ),
        ] {
            sql(&mut client, query).await?;
            assert_eq!(
                sql(&mut client, read).await?.rows,
                [[Some("hat".into()), Some(lower.into()), Some(upper.into())]],
                "{query}"
            );
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.update_targets")]
fn a_repeated_assignment_leaves_the_batch_untouched() {
    testo::action::execute::<State, UpdateTargets, UpdateTargets>(
        State::default(),
        &[ActionInstance::Sync(UpdateTargets)],
    );
}
