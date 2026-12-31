use integration_test::test_case::State;
use nuclei::io::AsyncWriteExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::super::{read_message, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct PagedReturning;

impl Action for PagedReturning {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for PagedReturning {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Stores (city TEXT, label TEXT, quantity INTEGER)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Stores (city, label, quantity) VALUES ('York', 'old', 1)",
        )
        .await?;
        fetch_pages(
            &mut client,
            b'i',
            "INSERT INTO Stores (city, label, quantity) VALUES \
             ('York', 'ignored', 2), (+22, 'fresh', +22) \
             ON CONFLICT (city) DO UPDATE SET label = 'changed' RETURNING label",
            ["changed", "fresh"],
            b"INSERT 0 2\0",
        )
        .await?;
        assert_eq!(
            sql(&mut client, "SELECT city FROM Stores WHERE label = 'fresh'")
                .await?
                .column(),
            ["22"]
        );
        assert_eq!(
            sql(&mut client, "SELECT quantity FROM Stores WHERE city = '22'")
                .await?
                .column(),
            ["22"]
        );
        fetch_pages(
            &mut client,
            b'u',
            "UPDATE Stores SET label = 'saved' RETURNING label",
            ["saved", "saved"],
            b"UPDATE 2\0",
        )
        .await?;
        fetch_pages(
            &mut client,
            b'd',
            "DELETE FROM Stores RETURNING label",
            ["saved", "saved"],
            b"DELETE 2\0",
        )
        .await
    }
}

async fn fetch_pages(
    client: &mut TcpStream,
    portal: u8,
    query: &str,
    rows: [&str; 2],
    command: &[u8],
) -> Result<(), WireError> {
    client.write_all(b"P").await?;
    client
        .write_all(&((query.len() + 8) as u32).to_be_bytes())
        .await?;
    client.write_all(b"\0").await?;
    client.write_all(query.as_bytes()).await?;
    client.write_all(b"\0\0\0").await?;
    client
        .write_all(&[b'B', 0, 0, 0, 13, portal, 0, 0, 0, 0, 0, 0, 0, 0])
        .await?;
    // The second page fills exactly. The unlimited Execute has no rows left.
    for limit in [1, 1, 0] {
        client
            .write_all(&[b'E', 0, 0, 0, 10, portal, 0, 0, 0, 0, limit])
            .await?;
    }
    client.write_all(b"S\0\0\0\x04").await?;

    let mut body = Vec::new();
    let mut rows = rows.into_iter();
    for &expected in b"12DsDsCZ" {
        let tag = read_message(client, &mut body).await?;
        if tag == b'E' {
            return Err(WireError::Server(body));
        }
        assert_eq!(tag, expected, "{query}");
        match tag {
            b'D' => {
                let value = rows.next().unwrap();
                assert_eq!(&body[..2], b"\0\x01", "{query}");
                assert_eq!(&body[2..6], &(value.len() as u32).to_be_bytes(), "{query}");
                assert_eq!(&body[6..], value.as_bytes(), "{query}");
            }
            b'C' => assert_eq!(body, command, "{query}"),
            b'Z' => assert_eq!(body, b"I", "{query}"),
            _ => assert!(body.is_empty(), "{query}"),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Serialize)]
struct PagingLimits;

impl Action for PagingLimits {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[derive(Default)]
struct Exchange {
    request: Vec<u8>,
    replies: Vec<u8>,
}

impl Exchange {
    fn send(&mut self, tag: u8, payload: &str, replies: &[u8]) {
        self.request.push(tag);
        self.request
            .extend_from_slice(&((payload.len() + 4) as u32).to_be_bytes());
        self.request.extend_from_slice(payload.as_bytes());
        self.replies.extend_from_slice(replies);
    }

    fn bind(&mut self, name: &str, statement: &str) {
        self.send(b'B', &format!("{name}\0{statement}\0\0\0\0\0\0\0"), b"2");
    }

    fn suspend(&mut self, name: &str) {
        self.bind(name, "q");
        self.send(b'E', &format!("{name}\0\0\0\0\x01"), b"Ds");
    }

    async fn sync(mut self, client: &mut TcpStream, error: &[u8]) -> Result<(), WireError> {
        self.send(b'S', "", b"Z");
        self.run(client, error).await
    }

    async fn run(self, client: &mut TcpStream, error: &[u8]) -> Result<(), WireError> {
        client.write_all(&self.request).await?;
        let mut body = Vec::new();
        for expected in self.replies {
            let tag = read_message(client, &mut body).await?;
            assert_eq!(tag, expected, "{body:?}");
            if tag == b'E' {
                let mut fields = body.split(|&byte| byte == 0);
                assert!(fields.clone().any(|field| field == error), "{body:?}");
                if error == b"C54000" {
                    assert!(fields.any(|field| field == b"Mportal paging limit exceeded"));
                }
            }
        }
        Ok(())
    }
}

impl Session for PagingLimits {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Stocks (name TEXT)").await?;
        sql(&mut client, "INSERT INTO Stocks (name) VALUES ('a'), ('b')").await?;
        let mut batch = Exchange::default();
        batch.send(b'P', "q\0SELECT name FROM Stocks\0\0\0", b"1");
        batch.send(b'P', "write\0DELETE FROM Stocks RETURNING name\0\0\0", b"1");
        for i in 0..128 {
            batch.suspend(&format!("p{i}"));
        }
        // Resume at capacity. Each release must let another name take its place.
        batch.send(b'E', "p0\0\0\0\0\x01", b"Ds");
        batch.send(b'E', "p0\0\0\0\0\0", b"C");
        batch.suspend("finished");
        // The slot freed by p0 is taken. Executing p0 again needs no slot.
        batch.send(b'E', "p0\0\0\0\0\x01", b"n");
        batch.send(b'C', "Pp1\0", b"3");
        batch.suspend("closed");
        batch.bind("p2", "q");
        batch.suspend("POSTGRESQL_DEFAULT_NAME");
        // Only a genuinely unnamed execution bypasses the named paging budget.
        batch.suspend("");
        batch.send(b'E', "\0\0\0\0\0", b"DC");
        batch.bind("overflow", "write");
        batch.send(b'E', "overflow\0\0\0\0\x01", b"E");
        batch.sync(&mut client, b"C54000").await?;

        // A recovery Sync releases capacity. A normal Sync must do so too.
        let mut batch = Exchange::default();
        let name = "é".repeat(512);
        batch.suspend(&name);
        for i in 1..128 {
            batch.suspend(&format!("after{i}"));
        }
        batch.sync(&mut client, b"").await?;
        let mut batch = Exchange::default();
        batch.suspend("normal");
        let oversized = format!("{name}x");
        batch.bind(&oversized, "write");
        batch.send(b'E', &format!("{oversized}\0\0\0\0\x01"), b"E");
        batch.sync(&mut client, b"C54000").await?;
        // The same oversized name is now unbound: no suspension slot is needed.
        let mut batch = Exchange::default();
        batch.send(b'E', &format!("{oversized}\0\0\0\0\x01"), b"E");
        batch.sync(&mut client, b"C26000").await?;
        assert_eq!(
            sql(&mut client, "SELECT name FROM Stocks ORDER BY name")
                .await?
                .column(),
            ["a", "b"]
        );

        // In an explicit block a Simple Query does not end the transaction.
        sql(&mut client, "BEGIN").await?;
        let mut batch = Exchange::default();
        batch.suspend("keep");
        batch.send(b'Q', "SELECT 1\0", b"TDCZ");
        batch.send(b'E', "keep\0\0\0\0\0", b"DC");
        batch.sync(&mut client, b"").await?;
        sql(&mut client, "ROLLBACK").await?;

        // A failed Simple Query in a block leaves the portal until Sync.
        sql(&mut client, "BEGIN").await?;
        let mut batch = Exchange::default();
        batch.suspend("aborted");
        batch.send(b'Q', "SELECT (\0", b"EZ");
        batch.run(&mut client, b"C42601").await?;
        let mut batch = Exchange::default();
        batch.send(b'E', "aborted\0\0\0\0\0", b"E");
        batch.sync(&mut client, b"C25P02").await?;
        sql(&mut client, "ROLLBACK").await?;

        // The literal library marker and the unnamed portal retain independent pages.
        let mut batch = Exchange::default();
        batch.suspend("POSTGRESQL_DEFAULT_NAME");
        batch.suspend("");
        batch.send(b'E', "POSTGRESQL_DEFAULT_NAME\0\0\0\0\0", b"DC");
        batch.send(b'E', "\0\0\0\0\x01", b"Ds");
        batch.send(b'E', "\0\0\0\0\0", b"C");
        batch.sync(&mut client, b"").await?;

        // End the block with a Simple Query, before any Sync can close the
        // suspended DELETE. Neither committed nor discarded rows may resume.
        for (end, abort) in [
            ("ROLLBACK", false),
            ("ROLLBACK", true),
            ("COMMIT", true),
            ("COMMIT", false),
        ] {
            sql(&mut client, "BEGIN").await?;
            let mut batch = Exchange::default();
            batch.bind("deleted", "write");
            batch.send(b'E', "deleted\0\0\0\0\x01", b"Ds");
            if abort {
                batch.send(b'Q', "SELECT (\0", b"EZ");
            }
            batch.send(b'Q', &format!("{end}\0"), b"CZ");
            batch.run(&mut client, b"C42601").await?;
            let mut resume = Exchange::default();
            resume.send(b'E', "deleted\0\0\0\0\0", b"E");
            resume.sync(&mut client, b"C26000").await?;
            let rows = sql(&mut client, "SELECT name FROM Stocks ORDER BY name")
                .await?
                .column();
            if end == "ROLLBACK" || abort {
                assert_eq!(rows, ["a", "b"]);
            } else {
                assert!(rows.is_empty());
            }
        }

        // Fresh values yield new document IDs rather than the tombstones above.
        sql(&mut client, "INSERT INTO Stocks (name) VALUES ('c'), ('d')").await?;
        sql(&mut client, "CREATE TABLE Removed (name TEXT)").await?;
        let mut prepare = Exchange::default();
        prepare.send(
            b'P',
            "remove\0DELETE FROM Removed RETURNING name\0\0\0",
            b"1",
        );
        prepare.sync(&mut client, b"").await?;
        // Without BEGIN, a Simple Query ends the implicit pipeline even on
        // error. Free every slot and invalidate the actual portal before Sync.
        for (query, reply, values) in [
            ("SELECT 1\0", b"TDCZ".as_slice(), "('e'), ('f')"),
            ("SELECT (\0", b"EZ".as_slice(), "('g'), ('h')"),
        ] {
            sql(
                &mut client,
                &format!("INSERT INTO Removed (name) VALUES {values}"),
            )
            .await?;
            let mut batch = Exchange::default();
            for i in 0..127 {
                batch.suspend(&format!("implicit{i}"));
            }
            batch.bind("removed", "remove");
            batch.send(b'E', "removed\0\0\0\0\x01", b"Ds");
            batch.send(b'Q', query, reply);
            batch.run(&mut client, b"C42601").await?;
            let mut resume = Exchange::default();
            resume.suspend("fresh");
            resume.send(b'E', "removed\0\0\0\0\0", b"E");
            resume.sync(&mut client, b"C26000").await?;
        }
        assert_eq!(sql(&mut client, "SELECT 1").await?.column(), ["1"]);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test(
    "defra.pg_compat.upsert.values_batch",
    "defra.pg_compat.portal.unnamed_pages"
)]
fn paging_limits_refuse_before_execution_and_release_slots() {
    testo::action::execute::<State, PagingLimits, PagingLimits>(
        State::default(),
        &[ActionInstance::Sync(PagingLimits)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
fn paged_returning_counts_every_affected_row() {
    testo::action::execute::<State, PagedReturning, PagedReturning>(
        State::default(),
        &[ActionInstance::Sync(PagedReturning)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct UnnamedPages;

impl Action for UnnamedPages {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for UnnamedPages {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        use super::super::{prepared::send_requests, read_output};

        sql(&mut client, "CREATE TABLE Scores (points INTEGER)").await?;
        sql(&mut client, "INSERT INTO Scores (points) VALUES (20), (10)").await?;
        let mut batch = Exchange::default();
        batch.send(
            b'P',
            "q\0SELECT points FROM Scores ORDER BY points\0\0\0",
            b"1",
        );
        batch.send(
            b'P',
            "add\0INSERT INTO Scores (points) VALUES (30), (40) RETURNING points\0\0\0",
            b"1",
        );
        batch.sync(&mut client, b"").await?;

        let mut body = Vec::new();
        for replace in [false, true] {
            send_requests(
                &mut client,
                &[
                    (b'B', b"\0q\0\0\0\0\0\0\0"),
                    (b'E', b"\0\0\0\0\x01"),
                    (b'H', b""),
                ],
            )
            .await?;
            assert_eq!(read_message(&mut client, &mut body).await?, b'2');
            assert_eq!(read_message(&mut client, &mut body).await?, b'D');
            assert_eq!(body, b"\0\x01\0\0\0\x0210");
            assert_eq!(read_message(&mut client, &mut body).await?, b's');
            if replace {
                // Fill both pages exactly. The final empty fetch counts this write only.
                send_requests(
                    &mut client,
                    &[
                        (b'B', b"\0add\0\0\0\0\0\0\0"),
                        (b'E', b"\0\0\0\0\x01"),
                        (b'E', b"\0\0\0\0\x01"),
                    ],
                )
                .await?;
            }
            send_requests(&mut client, &[(b'E', b"\0\0\0\0\0"), (b'S', b"")]).await?;
            let (rows, tag) = read_output(&mut client).await?;
            if replace {
                assert_eq!(rows.column(), ["30", "40"]);
                assert_eq!(tag, b"INSERT 0 2\0");
            } else {
                assert_eq!(rows.column(), ["20"]);
            }
        }
        assert_eq!(
            sql(&mut client, "SELECT points FROM Scores ORDER BY points")
                .await?
                .column(),
            ["10", "20", "30", "40"]
        );

        // Neither an explicit close nor a transaction boundary permits a resume.
        for close in [true, false] {
            let mut batch = Exchange::default();
            batch.suspend("");
            if close {
                batch.send(b'C', "P\0", b"3");
            } else {
                batch.send(b'S', "", b"Z");
            }
            batch.send(b'E', "\0\0\0\0\0", b"E");
            batch.sync(&mut client, b"C26000").await?;
        }
        sql(&mut client, "BEGIN").await?;
        let mut batch = Exchange::default();
        batch.suspend("");
        batch.send(b'Q', "SELECT 1\0", b"TDCZ");
        batch.send(b'E', "\0\0\0\0\0", b"E");
        batch.sync(&mut client, b"C26000").await?;
        sql(&mut client, "ROLLBACK").await?;
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.portal.unnamed_pages")]
fn unnamed_pages_resume_until_replaced_or_closed() {
    testo::action::execute::<State, UnnamedPages, UnnamedPages>(
        State::default(),
        &[ActionInstance::Sync(UnnamedPages)],
    );
}
