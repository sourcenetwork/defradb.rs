use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{read_message, run_session, send_query, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct AbortTransaction;

impl Action for AbortTransaction {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

struct Outcome {
    rows: Vec<String>,
    error: Option<Vec<u8>>,
    status: u8,
    tag: Option<String>,
}

impl Session for AbortTransaction {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let outcome = query(&mut client, "CREATE TABLE Items (name TEXT)").await?;
        assert_eq!(outcome.status, b'I');
        assert!(outcome.error.is_none());

        let live_begin = query(&mut client, "BEGIN").await?;
        assert_eq!(live_begin.status, b'T');
        assert_eq!(live_begin.tag.as_deref(), Some("BEGIN"));

        let inserted = query(&mut client, "INSERT INTO Items (name) VALUES ('discarded')").await?;
        assert_eq!(inserted.status, b'T');
        assert!(inserted.error.is_none());

        let live_abort = query(&mut client, "ABORT WORK AND NO CHAIN").await?;
        assert_eq!(live_abort.status, b'I');
        assert_eq!(live_abort.tag.as_deref(), Some("ROLLBACK"));
        assert!(live_abort.error.is_none());

        assert!(query(&mut client, "SELECT name FROM Items")
            .await?
            .rows
            .is_empty());
        assert_eq!(
            query(&mut client, "SELECT 1").await?.rows,
            vec!["1".to_string()]
        );

        let failed_begin = query(&mut client, "BEGIN").await?;
        assert_eq!(failed_begin.status, b'T');

        let failed = query(&mut client, "SELECT missing FROM Items").await?;
        assert_eq!(failed.status, b'E');
        assert!(failed.error.is_some());

        let failed_abort = query(&mut client, "ABORT").await?;
        assert_eq!(failed_abort.status, b'I');
        assert_eq!(failed_abort.tag.as_deref(), Some("ROLLBACK"));
        assert!(failed_abort.error.is_none());

        let next_begin = query(&mut client, "BEGIN").await?;
        assert_eq!(next_begin.status, b'T');
        let cleanup = query(&mut client, "ABORT").await?;
        assert_eq!(cleanup.status, b'I');

        assert_eq!(
            query(&mut client, "SELECT 1").await?.rows,
            vec!["1".to_string()]
        );
        Ok(())
    }
}

async fn query(client: &mut TcpStream, sql: &str) -> Result<Outcome, WireError> {
    send_query(client, sql).await?;
    let mut rows = Vec::new();
    let mut error = None;
    let mut tag = None;
    let mut body = Vec::new();
    loop {
        match read_message(client, &mut body).await? {
            b'Z' => {
                let status = *body.last().ok_or_else(|| {
                    WireError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "ReadyForQuery has no status",
                    ))
                })?;
                return Ok(Outcome {
                    rows,
                    error,
                    status,
                    tag,
                });
            }
            b'C' => {
                let bytes = body.strip_suffix(&[0]).unwrap_or(&body);
                tag = Some(String::from_utf8_lossy(bytes).into_owned());
            }
            b'E' => error = Some(std::mem::take(&mut body)),
            b'D' => {
                let length = u32::from_be_bytes(body[2..6].try_into().unwrap()) as usize;
                rows.push(std::str::from_utf8(&body[6..6 + length]).unwrap().into());
            }
            _ => {}
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.abort")]
fn abort_rolls_back_live_and_failed_transactions() {
    testo::action::execute::<State, AbortTransaction, AbortTransaction>(
        State::default(),
        &[ActionInstance::Sync(AbortTransaction)],
    );
}
