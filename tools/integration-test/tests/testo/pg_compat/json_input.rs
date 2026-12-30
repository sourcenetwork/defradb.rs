use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use serde_json::{json, Value};
use testo::prelude::*;

use super::{
    assert_error, catalog::bind_portal, prepared::send_requests, read_rows, run_session,
    send_parse, sql, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct JsonInput;

impl Action for JsonInput {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

// The ordinary SELECT encoder can print the same bytes for a document and
// a string containing its source. JOIN encodes the stored JSON type.
async fn stored(client: &mut TcpStream) -> Result<Vec<(i32, Option<Value>)>, WireError> {
    let reply = sql(
        client,
        "SELECT p.seq, p.payload FROM Items p JOIN Items i ON i.seq = p.seq",
    )
    .await?;
    let mut rows: Vec<_> = reply
        .rows
        .iter()
        .map(|row| {
            (
                row[0].as_ref().unwrap().parse().unwrap(),
                row[1].as_ref().map(|s| serde_json::from_str(s).unwrap()),
            )
        })
        .collect();
    rows.sort_by_key(|row| row.0);
    Ok(rows)
}

async fn check_json_predicates(client: &mut TcpStream) -> Result<(), WireError> {
    for (query, expected) in [
        (r#"SELECT seq FROM Items WHERE payload = '{"odd-key":[true,null,9007199254740993],"n":7}'"#, "1"),
        (r#"SELECT seq FROM Items WHERE '"7"' = payload"#, "2"),
        ("SELECT seq FROM Items WHERE payload = '7'", "3"),
        ("SELECT DISTINCT seq FROM Items WHERE payload = '7'", "3"),
        ("SELECT COUNT(*) FROM Items WHERE payload IN ('7', '\"7\"')", "2"),
        ("SELECT COUNT(DISTINCT seq) FROM Items WHERE payload = '7'", "1"),
        ("SELECT i.seq FROM Items i JOIN Items j ON i.seq = j.seq WHERE i.payload = '7' AND j.payload = '7'", "3"),
        ("SELECT seq FROM Items WHERE payload = '7' UNION SELECT seq FROM Items WHERE payload = 'false'", "3"),
    ] {
        assert_eq!(sql(client, query).await?.column(), [expected], "{query}");
    }
    assert_eq!(
        sql(
            client,
            "SELECT label, COUNT(*) FROM Items WHERE payload = '7' GROUP BY label"
        )
        .await?
        .rows,
        [vec![Some("seven".to_owned()), Some("1".to_owned())]]
    );
    let select = "SELECT seq FROM Items WHERE payload = $1";
    send_parse(client, select).await?;
    for (parameter, expected) in [(r#""7""#, "2"), ("7", "3")] {
        bind_portal(client, "", Some(parameter)).await?;
        send_requests(client, &[(b'E', &[0; 5]), (b'S', &[])]).await?;
        assert_eq!(read_rows(client).await?.column(), [expected]);
    }
    let before = stored(client).await?;
    for query in [
        "SELECT seq FROM Items WHERE payload = '{oops'",
        "UPDATE Items SET payload = '0' WHERE payload = '{oops'",
        "DELETE FROM Items WHERE payload = '{oops'",
    ] {
        assert_error(
            sql(client, query).await,
            query,
            "22P02",
            "invalid input syntax for type json",
        );
        assert_eq!(stored(client).await?, before, "{query}");
    }
    Ok(())
}

impl Session for JsonInput {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Items (seq BIGINT, payload JSONB, label TEXT)",
        )
        .await?;
        sql(
            &mut client,
            r#"INSERT INTO Items (seq, payload, label) VALUES
            (1, '{"n":7,"odd-key":[true,null,9007199254740993]}', '{oops'),
            (2, '"7"', 'plain'), (3, '7', 'seven'), (4, NULL, 'absent'), (5, 'null', 'nil')"#,
        )
        .await?;
        assert_eq!(
            stored(&mut client).await?,
            [
                (
                    1,
                    Some(json!({"n":7,"odd-key":[true,null,9007199254740993i64]}))
                ),
                (2, Some(json!("7"))),
                (3, Some(json!(7))),
                (4, None),
                (5, None)
            ]
        );
        assert_eq!(
            sql(&mut client, "SELECT label FROM Items WHERE seq = 1")
                .await?
                .column(),
            ["{oops"]
        );
        check_json_predicates(&mut client).await?;
        sql(&mut client, "BEGIN").await?;
        sql(
            &mut client,
            r#"UPDATE Items SET payload = '[true,4]' WHERE payload = '{"n":7,"odd-key":[true,null,9007199254740993]}'"#,
        )
        .await?;
        sql(
            &mut client,
            r#"INSERT INTO Items (seq,payload) VALUES (2,'[]'), (6,'false')
            ON CONFLICT (seq) DO UPDATE SET payload = '{"replaced":true}'"#,
        )
        .await?;
        sql(&mut client, "COMMIT").await?;
        let update = "UPDATE Items SET payload = $1 WHERE seq = 3";
        send_parse(&mut client, update).await?;
        bind_portal(&mut client, "", Some(r#"{"a b":"it's $1"}"#)).await?;
        send_requests(&mut client, &[(b'E', &[0; 5]), (b'S', &[])]).await?;
        read_rows(&mut client).await?;
        let expected = [
            (1, Some(json!([true, 4]))),
            (2, Some(json!({"replaced":true}))),
            (3, Some(json!({"a b":"it's $1"}))),
            (4, None),
            (5, None),
            (6, Some(json!(false))),
        ];
        // Rebind before a simple query replaces the unnamed prepared statement.
        bind_portal(&mut client, "", Some(r#"{"a":}"#)).await?;
        send_requests(&mut client, &[(b'E', &[0; 5]), (b'S', &[])]).await?;
        assert_error(
            read_rows(&mut client).await,
            update,
            "22P02",
            "invalid input syntax for type json",
        );
        assert_eq!(stored(&mut client).await?, expected);
        for query in [
            "INSERT INTO Items (seq,payload) VALUES (7,'[]'), (8,'{oops')",
            "UPDATE Items SET payload = 'invalid' WHERE seq = 1",
            "INSERT INTO Items (seq,payload) VALUES (7,'[]'), (2,'{oops') ON CONFLICT (seq) DO NOTHING",
            "INSERT INTO Items (seq,payload) VALUES (7,'[]'), (2,'1') ON CONFLICT (seq) DO UPDATE SET payload = 'oops'",
        ] {
            assert_error(sql(&mut client, query).await, query, "22P02", "invalid input syntax for type json");
            assert_eq!(stored(&mut client).await?, expected, "{query}");
        }
        sql(
            &mut client,
            r#"DELETE FROM Items WHERE payload = '{"a b":"it''s $1"}'"#,
        )
        .await?;
        let mut remaining = expected.to_vec();
        remaining.remove(2);
        assert_eq!(stored(&mut client).await?, remaining);
        sql(
            &mut client,
            "CREATE TABLE Entries (keyval JSON, result JSONB)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Entries (keyval,result) VALUES ('11','{}')",
        )
        .await?;
        sql(
            &mut client,
            r#"INSERT INTO Entries (keyval,result) VALUES ('11','[]')
            ON CONFLICT (keyval) DO UPDATE SET result = '{"value":9}'"#,
        )
        .await?;
        assert_eq!(
            sql(
                &mut client,
                "SELECT result FROM Entries WHERE keyval = '11'"
            )
            .await?
            .column(),
            [r#"{"value":9}"#]
        );
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.json_input")]
fn writes_store_json_values_not_their_source_text() {
    testo::action::execute::<State, JsonInput, JsonInput>(
        State::default(),
        &[ActionInstance::Sync(JsonInput)],
    );
}
