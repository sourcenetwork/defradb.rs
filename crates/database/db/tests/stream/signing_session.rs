//! The client-sign session over an in-memory socket: no HTTP, no WebSocket,
//! only the core's frames on a pair of channels.

use std::sync::Arc;

use crypto::PrivateKey;
use defra_core::signing::SigningConfig;
use futures::channel::mpsc;
use futures::{SinkExt, StreamExt};
use query::executor::{QueryRequest, QueryResponse};
use query::txn::TransactionHandle;
use web_time::{SystemTime, UNIX_EPOCH};

use crate::stream::signing::{
    serve, Inbound, ServerFrame, SessionStart, SignedAdmission, WaveAnswer,
};
use crate::stream::{Duplex, FrameError};

const CREATE: &str = r#"mutation { add_User(input: {name: "Ann"}) { _docID } }"#;

struct Client {
    private: crypto::Ed25519PrivateKey,
    caller: identity::Did,
    public_key_hex: String,
}

fn client() -> Client {
    let private = crypto::generate_ed25519().unwrap();
    let public_key_hex = hex::encode(private.public_key().raw());
    let public = crypto::public_key_from_string(crypto::KeyType::Ed25519, &public_key_hex).unwrap();
    Client {
        caller: identity::Did::new(public.did().unwrap()).unwrap(),
        private,
        public_key_hex,
    }
}

impl Client {
    fn start(&self) -> Inbound {
        Inbound::Start(SessionStart {
            query: CREATE.to_owned(),
            operation_name: None,
            variables: None,
            txn_id: None,
            public_key_hex: self.public_key_hex.clone(),
        })
    }

    fn answer(&self, wave: u64, blocks: &[bytes::Bytes]) -> Inbound {
        let signatures = blocks
            .iter()
            .map(|block| hex::encode(self.private.sign(block).unwrap()))
            .collect();
        Inbound::Signatures(WaveAnswer { wave, signatures })
    }
}

fn expiration() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 60
}

/// A mutation that signs its field blocks, then its composite block, and
/// reports what the signer gave back.
async fn sign_two_waves(
    _: QueryRequest,
    signing: SigningConfig,
    _: Option<TransactionHandle>,
) -> QueryResponse {
    let signer = signing
        .remote_signer
        .clone()
        .expect("the session signs remotely");
    let waves: [Vec<Arc<[u8]>>; 2] = [
        vec![Arc::from(b"name".as_slice()), Arc::from(b"age".as_slice())],
        vec![Arc::from(b"composite".as_slice())],
    ];
    for payloads in waves {
        let count = payloads.len();
        let signed = signer.sign_batch(payloads, None).await;
        if let Some(Err(failure)) = signed.iter().find(|signed| signed.is_err()) {
            return QueryResponse::error(failure.to_string());
        }
        assert_eq!(signed.len(), count);
    }
    QueryResponse::success(serde_json::json!({"add_User": [{"_docID": "bae-1"}]}))
}

/// The frame's kind, as the order checks read it.
fn kind(frame: &ServerFrame) -> String {
    match frame {
        ServerFrame::Wave { wave, .. } => format!("wave {wave}"),
        ServerFrame::Response(response) if response.has_errors() => format!(
            "response error: {}",
            serde_json::to_value(response).unwrap()["errors"][0]["message"]
                .as_str()
                .unwrap()
        ),
        ServerFrame::Response(_) => "response".to_owned(),
        ServerFrame::MessageTooLarge => "message too large".to_owned(),
    }
}

/// Every start the session accepts is admitted.
fn admit_all() -> impl SignedAdmission<std::future::Ready<bool>> {
    || std::future::ready(true)
}

/// How the server end reports its closed channel.
type Closed = fn(mpsc::SendError) -> FrameError;

type ServerEnd = Duplex<
    futures::sink::SinkMapErr<mpsc::UnboundedSender<ServerFrame>, Closed>,
    mpsc::UnboundedReceiver<Inbound>,
>;

/// Both ends of an in-memory socket.
fn socket() -> (
    ServerEnd,
    mpsc::UnboundedSender<Inbound>,
    mpsc::UnboundedReceiver<ServerFrame>,
) {
    let (to_client, from_server) = mpsc::unbounded();
    let (to_server, from_client) = mpsc::unbounded();
    let closed: Closed = |error| FrameError::Connection(error.to_string());
    (
        Duplex::new(to_client.sink_map_err(closed), from_client),
        to_server,
        from_server,
    )
}

/// Run one session; the client sends `before` after its start, then answers
/// every wave honestly. Returns every frame the server sent.
fn session(client: &Client, before: Vec<Inbound>) -> Vec<String> {
    let (mut server, mut to_server, mut from_server) = socket();
    let frames = futures_lite::future::block_on(async {
        let speak = async {
            to_server.send(client.start()).await.unwrap();
            for frame in before {
                to_server.send(frame).await.unwrap();
            }
            let mut frames = Vec::new();
            while let Some(frame) = from_server.next().await {
                frames.push(kind(&frame));
                match frame {
                    ServerFrame::Wave { wave, blocks } => {
                        to_server.send(client.answer(wave, &blocks)).await.unwrap()
                    }
                    ServerFrame::Response(_) | ServerFrame::MessageTooLarge => break,
                }
            }
            frames
        };
        let serving = serve(
            &mut server,
            &client.caller,
            expiration(),
            query::QueryLimits::default(),
            sign_two_waves,
            admit_all(),
        );
        futures::join!(serving, speak).1
    });
    drop(server);
    assert!(
        futures_lite::future::block_on(from_server.next()).is_none(),
        "no frame follows the session's last one"
    );
    frames
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.reuse")]
fn a_second_start_between_waves_ends_the_session() {
    let client = client();
    let (mut server, mut to_server, mut from_server) = socket();
    let (end, frames) = futures_lite::future::block_on(async {
        let speak = async {
            to_server.send(client.start()).await.unwrap();
            let mut frames = Vec::new();
            while let Some(frame) = from_server.next().await {
                frames.push(kind(&frame));
                match frame {
                    ServerFrame::Wave { wave, blocks } => {
                        to_server.send(client.answer(wave, &blocks)).await.unwrap();
                        // A second start arrives between two waves.
                        to_server.send(client.start()).await.unwrap();
                    }
                    ServerFrame::Response(_) | ServerFrame::MessageTooLarge => break,
                }
            }
            frames
        };
        let caller = &client.caller;
        // The server's end closes once `serve` returns, so a session that
        // ends early ends the client's read loop instead of leaving it waiting.
        let serving = async move {
            let end = serve(
                &mut server,
                caller,
                expiration(),
                query::QueryLimits::default(),
                sign_two_waves,
                admit_all(),
            )
            .await;
            drop(server);
            end
        };
        futures::join!(serving, speak)
    });
    // The second start ended the session: the mutation's response never goes
    // out behind a frame the client cannot match to the operation it started.
    assert!(!frames.contains(&"response".to_owned()), "{frames:?}");
    assert_eq!(end, crate::stream::signing::SessionEnd::Closed);
}

#[test]
#[mantra_macros::req_test(
    "defra.signature.client_session.waves",
    "defra.signature.client_session.keepalive"
)]
fn a_result_after_the_last_wave_still_reaches_the_client() {
    let client = client();
    let (mut server, mut to_server, mut from_server) = socket();
    let frames = futures_lite::future::block_on(async {
        let speak = async {
            to_server.send(client.start()).await.unwrap();
            let mut frames = Vec::new();
            while let Some(frame) = from_server.next().await {
                frames.push(kind(&frame));
                match frame {
                    ServerFrame::Wave { wave, blocks } => {
                        to_server.send(client.answer(wave, &blocks)).await.unwrap()
                    }
                    // The execution drops its `SigningConfig` after its last
                    // wave and only then produces its result: the signer's
                    // channel ends first, and the response must still go out.
                    ServerFrame::Response(_) | ServerFrame::MessageTooLarge => break,
                }
            }
            frames
        };
        let drop_signer_after_last_wave =
            |_: QueryRequest, signing: SigningConfig, _: Option<TransactionHandle>| async move {
                let signer = signing
                    .remote_signer
                    .clone()
                    .expect("the session signs remotely");
                let signed = signer
                    .sign_batch(vec![Arc::from(b"only".as_slice())], None)
                    .await;
                assert!(matches!(signed.first(), Some(Ok(_))));
                // Every clone of the signer goes away before the result exists.
                drop(signer);
                drop(signing);
                workers::yield_now().await;
                QueryResponse::success(serde_json::json!({"add_User": [{"_docID": "bae-1"}]}))
            };
        let caller = &client.caller;
        // The server's end closes once `serve` returns, so a session that
        // ends early ends the client's read loop instead of leaving it waiting.
        let serving = async move {
            serve(
                &mut server,
                caller,
                expiration(),
                query::QueryLimits::default(),
                drop_signer_after_last_wave,
                admit_all(),
            )
            .await;
            drop(server);
        };
        futures::join!(serving, speak).1
    });
    assert_eq!(frames, ["wave 1", "response"]);
}

#[test]
fn a_clean_response_reports_the_socket_reusable() {
    let client = client();
    let (mut server, mut to_server, mut from_server) = socket();
    let end = futures_lite::future::block_on(async {
        let speak = async {
            to_server.send(client.start()).await.unwrap();
            while let Some(frame) = from_server.next().await {
                match frame {
                    ServerFrame::Wave { wave, blocks } => {
                        to_server.send(client.answer(wave, &blocks)).await.unwrap()
                    }
                    ServerFrame::Response(_) | ServerFrame::MessageTooLarge => break,
                }
            }
        };
        let serving = serve(
            &mut server,
            &client.caller,
            expiration(),
            query::QueryLimits::default(),
            sign_two_waves,
            admit_all(),
        );
        futures::join!(serving, speak).0
    });
    assert_eq!(end, crate::stream::signing::SessionEnd::Reusable);
}

#[test]
fn a_session_sends_each_wave_after_the_last_answer_then_its_response() {
    let client = client();
    assert_eq!(
        session(&client, Vec::new()),
        ["wave 1", "wave 2", "response"]
    );
}

#[test]
fn an_answer_for_a_wave_never_sent_refuses_the_session() {
    let client = client();
    let stray = Inbound::Signatures(WaveAnswer {
        wave: 9,
        signatures: Vec::new(),
    });
    let frames = session(&client, vec![stray]);
    // The stray answer reaches the server before or after it opens wave 1;
    // either way no signature is taken and wave 2 is never asked for.
    assert!(
        frames == ["response error: signing wave 9 is outside the approved graph"]
            || frames
                == [
                    "wave 1",
                    "response error: signing wave 9 is outside the approved graph"
                ],
        "{frames:?}"
    );
}

/// A transport keep-alive that arrives before a wave's answer has nothing for
/// the session: the session keeps waiting for the answer and finishes.
#[test]
fn a_keep_alive_before_a_waves_answer_does_not_end_the_session() {
    let client = client();
    let (mut server, mut to_server, mut from_server) = socket();
    let frames = futures_lite::future::block_on(async {
        let speak = async {
            to_server.send(client.start()).await.unwrap();
            let mut frames = Vec::new();
            while let Some(frame) = from_server.next().await {
                frames.push(kind(&frame));
                match frame {
                    ServerFrame::Wave { wave, blocks } => {
                        // A ping lands between the wave and the answer.
                        to_server.send(Inbound::KeepAlive).await.unwrap();
                        to_server.send(client.answer(wave, &blocks)).await.unwrap()
                    }
                    ServerFrame::Response(_) | ServerFrame::MessageTooLarge => break,
                }
            }
            frames
        };
        let caller = &client.caller;
        // The server's end closes once `serve` returns, so a session that
        // ends early ends the client's read loop instead of leaving it waiting.
        let serving = async move {
            let end = serve(
                &mut server,
                caller,
                expiration(),
                query::QueryLimits::default(),
                sign_two_waves,
                admit_all(),
            )
            .await;
            drop(server);
            end
        };
        futures::join!(serving, speak).1
    });
    assert_eq!(frames, ["wave 1", "wave 2", "response"]);
}

/// A transport keep-alive that arrives before the start has nothing for the
/// session either: it is skipped and the start that follows still opens the
/// session, so the client is not left without its response.
#[test]
#[mantra_macros::req_test("defra.signature.client_session.keepalive")]
fn a_keep_alive_before_the_start_does_not_end_the_session() {
    let client = client();
    let (mut server, mut to_server, mut from_server) = socket();
    let frames = futures_lite::future::block_on(async {
        let speak = async {
            // A ping lands between the socket opening and the start.
            to_server.send(Inbound::KeepAlive).await.unwrap();
            to_server.send(client.start()).await.unwrap();
            let mut frames = Vec::new();
            while let Some(frame) = from_server.next().await {
                frames.push(kind(&frame));
                match frame {
                    ServerFrame::Wave { wave, blocks } => {
                        to_server.send(client.answer(wave, &blocks)).await.unwrap()
                    }
                    ServerFrame::Response(_) | ServerFrame::MessageTooLarge => break,
                }
            }
            frames
        };
        let caller = &client.caller;
        let serving = async move {
            let end = serve(
                &mut server,
                caller,
                expiration(),
                query::QueryLimits::default(),
                sign_two_waves,
                admit_all(),
            )
            .await;
            drop(server);
            end
        };
        futures::join!(serving, speak).1
    });
    assert_eq!(frames, ["wave 1", "wave 2", "response"]);
}

#[test]
fn a_session_that_does_not_open_with_its_start_sends_nothing() {
    let client = client();
    let (mut server, mut to_server, mut from_server) = socket();
    futures_lite::future::block_on(async {
        to_server.send(client.answer(1, &[])).await.unwrap();
        serve(
            &mut server,
            &client.caller,
            expiration(),
            query::QueryLimits::default(),
            sign_two_waves,
            admit_all(),
        )
        .await;
    });
    drop(server);
    assert!(futures_lite::future::block_on(from_server.next()).is_none());
}

const INVALID_KEY: &str = "response error: the public key is not valid: \
                            client signing takes an Ed25519 public key in hex";

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn a_key_in_capitals_is_refused_as_an_invalid_key_before_any_wave() {
    let mut client = client();
    client.public_key_hex = client.public_key_hex.to_uppercase();
    assert_eq!(session(&client, Vec::new()), [INVALID_KEY]);
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn a_key_that_is_not_hex_is_refused_as_an_invalid_key_before_any_wave() {
    let mut client = client();
    client.public_key_hex = "not hex".to_owned();
    assert_eq!(session(&client, Vec::new()), [INVALID_KEY]);
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn a_refused_key_ends_the_session_for_good() {
    let mut client = client();
    client.public_key_hex = client.public_key_hex.to_uppercase();
    let (mut server, mut to_server, mut from_server) = socket();
    let end = futures_lite::future::block_on(async {
        to_server.send(client.start()).await.unwrap();
        serve(
            &mut server,
            &client.caller,
            expiration(),
            query::QueryLimits::default(),
            sign_two_waves,
            admit_all(),
        )
        .await
    });
    assert_eq!(end, crate::stream::signing::SessionEnd::Closed);
    drop(server);
    assert_eq!(
        kind(&futures_lite::future::block_on(from_server.next()).unwrap()),
        INVALID_KEY
    );
    assert!(futures_lite::future::block_on(from_server.next()).is_none());
}

/// A transport whose frame limit every wave exceeds: it refuses a wave, as
/// the WebSocket adapter refuses an oversized message, before sending it.
struct Bounded(mpsc::UnboundedSender<ServerFrame>);

impl futures::Sink<ServerFrame> for Bounded {
    type Error = FrameError;

    fn poll_ready(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), FrameError>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn start_send(self: std::pin::Pin<&mut Self>, frame: ServerFrame) -> Result<(), FrameError> {
        match frame {
            ServerFrame::Wave { .. } => Err(FrameError::TooLarge),
            frame => self
                .0
                .unbounded_send(frame)
                .map_err(|error| FrameError::Connection(error.to_string())),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), FrameError>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_close(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), FrameError>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[test]
fn a_wave_too_large_for_the_transport_ends_the_session_with_its_notice() {
    let client = client();
    let (to_client, from_server) = mpsc::unbounded();
    let (mut to_server, from_client) = mpsc::unbounded();
    let bounded = Bounded(to_client);
    let mut server = Duplex::new(bounded, from_client);
    futures_lite::future::block_on(async {
        to_server.send(client.start()).await.unwrap();
        serve(
            &mut server,
            &client.caller,
            expiration(),
            query::QueryLimits::default(),
            sign_two_waves,
            admit_all(),
        )
        .await;
    });
    drop(server);
    let frames: Vec<String> = futures_lite::future::block_on(from_server.collect::<Vec<_>>())
        .iter()
        .map(kind)
        .collect();
    assert_eq!(frames, ["message too large"]);
}
