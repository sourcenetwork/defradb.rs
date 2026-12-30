use integration_test::test_case::State;
use nuclei::io::{AsyncReadExt, AsyncWriteExt};
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{read_message, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct ClientEncoding;

impl Action for ClientEncoding {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

async fn start(
    address: std::net::SocketAddr,
    encoding: Option<&str>,
) -> Result<TcpStream, WireError> {
    let mut client = TcpStream::connect(address).await?;
    let mut message = b"\0\x03\0\0user\0anonymous\0database\0test\0".to_vec();
    if let Some(name) = encoding {
        message.extend_from_slice(b"client_encoding\0");
        message.extend_from_slice(name.as_bytes());
        message.push(0);
    }
    message.push(0);
    client
        .write_all(&((message.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(&message).await?;
    Ok(client)
}

impl Session for ClientEncoding {
    type Output = ();

    async fn exchange(self, client: TcpStream, _: std::net::SocketAddr) -> Result<(), WireError> {
        let address = client.get_ref().peer_addr()?;
        drop(client);
        let mut body = Vec::new();
        for encoding in [None, Some("UTF8"), Some("uTf-8"), Some("unicode")] {
            let mut client = start(address, encoding).await?;
            let mut advertised = false;
            loop {
                match read_message(&mut client, &mut body).await? {
                    b'S' if body.starts_with(b"client_encoding\0") => {
                        assert_eq!(body, b"client_encoding\0UTF8\0");
                        advertised = true;
                    }
                    b'E' => return Err(WireError::Server(body)),
                    b'Z' => break,
                    _ => {}
                }
            }
            assert!(advertised, "{encoding:?}");
            assert_eq!(
                sql(&mut client, "SELECT 'café 東京'").await?.column(),
                ["café 東京"]
            );
        }

        for name in ["NO_SUCH_CHARSET", "LATIN1"] {
            let mut client = start(address, Some(name)).await?;
            assert_eq!(read_message(&mut client, &mut body).await?, b'E');
            let fields: Vec<_> = body.split(|&b| b == 0).collect();
            assert!(fields.contains(&b"SFATAL".as_slice()));
            assert!(fields.contains(&b"C22023".as_slice()));
            let message = format!(r#"Minvalid value for parameter "client_encoding": "{name}""#);
            assert!(fields.contains(&message.as_bytes()));
            assert_eq!(
                client.read(&mut [0]).await?,
                0,
                "ReadyForQuery after refusal"
            );
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.client_encoding")]
fn startup_accepts_only_utf8_client_encodings() {
    testo::action::execute::<State, ClientEncoding, ClientEncoding>(
        State::default(),
        &[ActionInstance::Sync(ClientEncoding)],
    );
}
