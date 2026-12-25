use std::rc::Rc;

use p2p::message::{IdentityRequest, IdentityResponse};
use p2p::rt::oneshot;
use p2p::transport::{PeerAddr, PeerId};

use super::{loopback, seed};
use crate::endpoint::NucleiIo;
use crate::{services, wire};

pub(super) enum Response {
    Valid,
    Close(u64),
    Malformed,
    UnsupportedVersion,
}

pub(super) struct AdmissionPeer {
    pub id: PeerId,
    pub address: PeerAddr,
    pub observed: oneshot::Receiver<()>,
    pub release: oneshot::Sender<()>,
    pub closed: oneshot::Receiver<()>,
    pub finish: oneshot::Sender<()>,
    pub task: edge::Task<()>,
}

/// A real pinc endpoint whose identity handler waits for the test's release.
pub(super) async fn start(response: Response) -> AdmissionPeer {
    start_sequence(vec![response]).await
}

/// Like [`start`], answering one identity probe per response on the same
/// connection; only the first waits for the release.
pub(super) async fn start_sequence(responses: Vec<Response>) -> AdmissionPeer {
    let (ready, started) = oneshot::channel();
    let (observed, received) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let (closed, ended) = oneshot::channel();
    let (finish, finished) = oneshot::channel();
    let task = edge::testing::edge().spawn_pinned(move || async move {
        let socket = nuclei::Handle::<std::net::UdpSocket>::bind(loopback())
            .await
            .unwrap();
        let local = socket.local_addr().unwrap();
        let endpoint = pinc::Pinc::builder()
            .seed(&seed())
            .unwrap()
            .alpn(services::ALPN_MUX)
            .local_addr(local)
            .limits(pinc::Limits {
                connections: 2,
                ..Default::default()
            })
            .build_io(NucleiIo {
                socket: Rc::new(socket),
            })
            .unwrap();
        let runner = endpoint.clone();
        let _running = nuclei::spawn_local(async move {
            let _ = runner.run().await;
        });
        let id = PeerId::new(pinc::node_to_string(&endpoint.id()));
        let address = PeerAddr::new(
            pinc::NodeAddr::new(endpoint.id())
                .with_direct(local)
                .ticket(),
        );
        ready.send((id, address)).unwrap();
        let connection = endpoint.accept().await.unwrap().into_connection();
        let mut first = Some((observed, resume));
        let mut responses = responses.into_iter().peekable();
        while let Some(response) = responses.next() {
            // After admission the node also opens other services' streams
            // (peer records); only identity probes are answered.
            let (mut send, mut recv) = loop {
                let (send, mut recv) = connection.accept_bi().await.unwrap();
                if pinc::read_tag(&mut recv).await.unwrap() == services::STREAM_IDENTITY {
                    break (send, recv);
                }
            };
            let length = wire::read_length(&mut recv).await.unwrap();
            assert!(length <= services::MAX_IDENTITY_MSG_SIZE);
            let mut body = vec![0; length];
            recv.read_exact(&mut body).await.unwrap();
            let request: IdentityRequest = wire::decode(body).unwrap();
            assert_eq!(request.peer_id, pinc::node_to_string(&connection.remote()));
            if let Some((observed, resume)) = first.take() {
                observed.send(()).unwrap();
                resume.await.unwrap();
            }
            let body = match response {
                Response::Close(code) => {
                    connection.close(code).await;
                    break;
                }
                Response::Valid => wire::encode(&IdentityResponse::identity_unconfigured(
                    &request.message_id,
                ))
                .unwrap(),
                Response::UnsupportedVersion => {
                    let mut reply = IdentityResponse::identity_unconfigured(&request.message_id);
                    reply.version = "unsupported".to_owned();
                    wire::encode(&reply).unwrap()
                }
                Response::Malformed => vec![0xff],
            };
            wire::write_payload(&mut send, &body).await.unwrap();
            send.finish().await.unwrap();
            if responses.peek().is_none() {
                connection.closed().await;
            }
        }
        let _ = closed.send(());
        finished.await.unwrap();
        endpoint.close().await;
    });
    let (id, address) = started.await.unwrap();
    AdmissionPeer {
        id,
        address,
        observed: received,
        release,
        closed: ended,
        finish,
        task,
    }
}
