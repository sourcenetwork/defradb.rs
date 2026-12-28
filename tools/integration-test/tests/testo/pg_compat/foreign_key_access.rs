use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use identity::{Identity as _, IdentityKeyType};
use integration_test::scenario::identity as seeds;
use integration_test::test_case::State;
use nuclei::io::AsyncWriteExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use serde_json::json;
use testo::prelude::*;

use super::{
    assert_error, read_message, read_rows, run_session, sql, Response, Session, WireError,
};

/// The identity that owns the node's access control, and one it grants nothing.
const OWNER: u64 = 1;
const OUTSIDER: u64 = 2;

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: patch-collection";

const ALTER: &str =
    "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";

/// A reference that the owner registers, and the outsider is refused, is
/// followed by a `DELETE` of any session.
struct Report {
    /// What each statement the outsider sent was answered with.
    refused: Vec<(&'static str, Response)>,
    /// What the owner then found of the tables those statements named.
    missing: Vec<(&'static str, Response)>,
    /// `Posts` once the owner deleted a user the refused reference joined.
    posts_without_reference: Vec<String>,
    allowed: Response,
    /// `Posts` once the owner deleted a user the allowed reference joined.
    posts_with_reference: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct ForeignKeyAccess;

impl Action for ForeignKeyAccess {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let report = state
            .block_on(edge.spawn(run_session(edge.clone(), Owned(edge.clone()))))
            .unwrap();
        assert_eq!(report.refused.len(), 3);
        for (statement, response) in report.refused {
            assert_error(response, statement, "42501", NOT_AUTHORIZED);
        }
        // The statements that create a table, refused, did not create it.
        assert_eq!(report.missing.len(), 2);
        for (table, response) in report.missing {
            assert!(
                matches!(response, Err(WireError::Server(_))),
                "{table} exists: {response:?}"
            );
        }
        // The reference the outsider was refused is not followed: deleting
        // the user left its post, and the owner's reference, which is the
        // same statement, removes the post of the user deleted after it.
        assert_eq!(report.posts_without_reference, ["hello"]);
        assert!(report.allowed.is_ok(), "{:?}", report.allowed);
        assert_eq!(report.posts_with_reference, ["hello"]);
    }
}

/// The session of the scenario, which makes its collections over HTTP.
struct Owned(edge::Edge);

impl Session for Owned {
    type Output = Report;

    fn node_owner(&self) -> Option<String> {
        Some(seeds::did(OWNER))
    }

    async fn exchange(
        self,
        client: TcpStream,
        http: SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let address = client.peer_addr()?;
        let mut owner = login(address, OWNER).await?;
        let mut outsider = login(address, OUTSIDER).await?;

        // `CREATE TABLE` runs as the node, not the session, so the owner makes
        // the collections over HTTP.
        create_collections(&self.0, http).await;
        for query in [
            "INSERT INTO Users (name) VALUES ('Ada')",
            "INSERT INTO Posts (title, author) VALUES ('hello', 'Ada')",
        ] {
            sql(&mut owner, query).await?;
        }

        let mut refused = Vec::new();
        for statement in [
            // Both tables exist, and the outsider may change neither.
            ALTER,
            "CREATE TABLE Comments (body TEXT, post TEXT REFERENCES Posts(title) ON DELETE CASCADE)",
            // A table that does not exist yet is whichever collection takes the name.
            "CREATE TABLE Likes (who TEXT REFERENCES Ghosts(name) ON DELETE CASCADE)",
        ] {
            refused.push((statement, sql(&mut outsider, statement).await));
        }
        let mut missing = Vec::new();
        for (table, query) in [
            ("Comments", "SELECT body FROM Comments"),
            ("Likes", "SELECT who FROM Likes"),
        ] {
            missing.push((table, sql(&mut owner, query).await));
        }

        sql(&mut owner, "DELETE FROM Users WHERE name = 'Ada'").await?;
        let posts_without_reference = posts(&mut owner).await?;

        let allowed = sql(&mut owner, ALTER).await;
        for query in [
            "INSERT INTO Users (name) VALUES ('Bea')",
            "INSERT INTO Posts (title, author) VALUES ('bye', 'Bea')",
            "DELETE FROM Users WHERE name = 'Bea'",
        ] {
            sql(&mut owner, query).await?;
        }
        let posts_with_reference = posts(&mut owner).await?;
        Ok(Report {
            refused,
            missing,
            posts_without_reference,
            allowed,
            posts_with_reference,
        })
    }
}

async fn posts(client: &mut TcpStream) -> Result<Vec<String>, WireError> {
    let mut titles = sql(client, "SELECT title FROM Posts").await?.column();
    titles.sort_unstable();
    Ok(titles)
}

/// The token client identity `seed` signs for `audience`.
fn token(seed: u64, audience: &str) -> String {
    let signer = seeds::identity(seed);
    let key_type = IdentityKeyType::try_from(signer.pub_key().key_type()).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_secs();
    let claims = json!({
        "sub": signer.pub_key().to_hex_string(),
        "iss": seeds::did(seed),
        "exp": now + 300,
        "nbf": now - 600,
        "iat": now - 600,
        "aud": [audience],
        "key_type": key_type.to_string(),
    });
    String::from_utf8(identity::sign_claims(&signer, &claims).unwrap()).unwrap()
}

/// The collections the scenario joins, made by the owner of the node.
async fn create_collections(edge: &edge::Edge, http: SocketAddr) {
    let response = net::http::Client::new(edge.clone())
        .post(format!("http://{http}/api/v0/collections"))
        .header("Content-Type", "text/plain")
        .header(
            "Authorization",
            format!("Bearer {}", token(OWNER, &http.to_string())),
        )
        .body("type Users { name: String } type Posts { title: String author: String }")
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
}

/// A session that logged in as client identity `seed`, with the token it
/// signed for the node's Postgres address.
async fn login(address: SocketAddr, seed: u64) -> Result<TcpStream, WireError> {
    let did = seeds::did(seed);
    let token = token(seed, &address.to_string());

    let mut client = TcpStream::connect(address).await?;
    let mut body = 196_608u32.to_be_bytes().to_vec();
    body.extend_from_slice(format!("user\0{did}\0database\0test\0\0").as_bytes());
    client
        .write_all(&((body.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(&body).await?;
    // The server asks for the token as a cleartext password.
    let mut asked = Vec::new();
    assert_eq!(read_message(&mut client, &mut asked).await?, b'R');
    assert_eq!(asked, 3u32.to_be_bytes());
    let password = format!("{token}\0");
    client.write_all(b"p").await?;
    client
        .write_all(&((password.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(password.as_bytes()).await?;
    read_rows(&mut client).await?;
    Ok(client)
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_reference_the_caller_may_not_change_is_refused_and_never_followed() {
    testo::action::execute::<State, ForeignKeyAccess, ForeignKeyAccess>(
        State::default(),
        &[ActionInstance::Sync(ForeignKeyAccess)],
    );
}
