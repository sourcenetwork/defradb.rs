use std::net::TcpListener;

use cli::commands::client::http_client::HttpClient;
use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use serde_json::{json, Value};
use testo::prelude::*;

use super::{run_session_on, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct JsonbResults;

impl Action for JsonbResults {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let http = HttpClient::new(&url, &edge).unwrap();
        state
            .block_on(edge.spawn(run_session_on(edge.clone(), ReadJsonb(http), listener)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.jsonb_results")]
fn jsonb_results_preserve_types() {
    testo::action::execute::<State, JsonbResults, JsonbResults>(
        State::default(),
        &[ActionInstance::Sync(JsonbResults)],
    );
}

struct ReadJsonb(HttpClient);

impl Session for ReadJsonb {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Items (seq INT, payload JSONB, label TEXT, active BOOLEAN)",
        )
        .await?;
        // Seed typed documents independently of how SQL parses quoted inputs.
        let mut docs = [
            json!({"seq":1, "payload":"123", "label":"123", "active":true}),
            json!({"seq":2, "payload":"hello", "label":"hello", "active":false}),
            json!({"seq":3, "payload":true, "label":"true", "active":true}),
            json!({"seq":4, "payload":false, "label":"false", "active":false}),
            json!({"seq":5, "payload":123, "label":"123", "active":true}),
            json!({"seq":6, "payload":"null"}),
            json!({"seq":7, "payload":"\"quoted\"\\line\n\t雪"}),
            json!({"seq":8, "payload":{"nested":[true, null, "123"]}}),
            json!({"seq":9}),
        ];
        self.0
            .add_docs(None, "Items", &docs, &Default::default())
            .await
            .map_err(std::io::Error::other)?;
        let returning = sql(
            &mut client,
            "UPDATE Items SET label = 'changed' WHERE seq = 6 RETURNING payload",
        )
        .await?;
        assert_eq!(returning.fields, [("payload".to_owned(), 3802)]);
        assert_eq!(returning.column(), [r#""null""#]);
        docs[5]["label"] = json!("changed");

        for in_txn in [false, true] {
            if in_txn {
                sql(&mut client, "BEGIN").await?;
            }
            let output = sql(
                &mut client,
                "SELECT payload, label, active FROM Items ORDER BY seq",
            )
            .await?;
            assert_eq!(
                output.fields,
                [("payload", 3802), ("label", 25), ("active", 16)]
                    .map(|(name, oid)| (name.to_owned(), oid))
            );
            assert_eq!(output.rows.len(), docs.len());
            for (row, doc) in output.rows.iter().zip(&docs) {
                let payload = row[0]
                    .as_deref()
                    .map(serde_json::from_str::<Value>)
                    .transpose()
                    .unwrap();
                assert_eq!(payload.as_ref(), doc.get("payload"));
                assert_eq!(row[1].as_deref(), doc["label"].as_str());
                assert_eq!(
                    row[2].as_deref(),
                    doc["active"].as_bool().map(|b| if b { "t" } else { "f" })
                );
            }
        }
        sql(&mut client, "COMMIT").await?;
        let inserted = sql(
            &mut client,
            "INSERT INTO Items (seq, payload) VALUES (10, true) RETURNING payload",
        )
        .await?;
        assert_eq!(inserted.fields, [("payload".to_owned(), 3802)]);
        assert_eq!(inserted.column(), ["true"]);
        Ok(())
    }
}
