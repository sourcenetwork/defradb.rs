//! What a block backup's target does with a stream the client library would
//! not write, and with a caller that waits: an upload read message by message
//! below the client, and an order of checks the client cannot see. Every wait
//! has a deadline and none sleeps.

use std::convert::Infallible;

use defra_p2p_adapter::rpc::frame::{Call, Failure, Reply};
use defra_p2p_adapter::rpc::{BackupExportRequest, StreamOperation};
use defra_pinc::{DefraProtocol, ProtocolRecvStream, ProtocolSendStream};
use futures::{stream, StreamExt};
use query::txn::WriteOutcome;
use serde::Serialize;

use super::peer_backup::{export, serving, users};
use super::peer_streams::{owner, plain, refused, within};
use super::*;

/// The messages of an upload, as the client library frames them.
#[derive(Serialize)]
enum Message {
    Chunk(Vec<u8>),
}

/// One import stream, written and read message by message.
struct Upload {
    send: ProtocolSendStream,
    recv: ProtocolRecvStream,
    arrived: Vec<u8>,
}

impl Upload {
    async fn open(caller: &Node, address: &str, token: String) -> Self {
        let operation = StreamOperation::BackupImport { length: None };
        Self::open_as(caller, address, token, None, operation).await
    }

    async fn open_as(
        caller: &Node,
        address: &str,
        token: String,
        txn: Option<&str>,
        operation: StreamOperation,
    ) -> Self {
        let call = Call {
            version: 1,
            token: Some(token),
            txn: txn.map(str::to_owned),
            operation,
        };
        let (peer, addrs) = defra_pinc::parse_public_peer_addr(address).unwrap();
        let transport = caller
            .p2p_system()
            .unwrap()
            .pinc_transport()
            .unwrap()
            .clone();
        let (send, recv) = transport
            .open_defra_stream(
                &peer,
                addrs,
                DefraProtocol::RpcStream,
                call.encode().unwrap(),
            )
            .await
            .unwrap();
        Self {
            send,
            recv,
            arrived: Vec::new(),
        }
    }

    async fn piece(&mut self, bytes: &[u8]) {
        let body = defra_core::cbor::to_vec(&Message::Chunk(bytes.to_vec())).unwrap();
        let mut framed = (body.len() as u32).to_be_bytes().to_vec();
        framed.extend_from_slice(&body);
        self.send.write_vec(framed).await.unwrap();
    }

    /// The next message, `None` once the target ended the stream.
    async fn next(&mut self) -> Option<Reply> {
        loop {
            if let Some(length) = self.arrived.get(..4) {
                let length = u32::from_be_bytes(length.try_into().unwrap()) as usize;
                if self.arrived.len() >= 4 + length {
                    let rest = self.arrived.split_off(4 + length);
                    let message = std::mem::replace(&mut self.arrived, rest);
                    return Some(defra_core::cbor::from_slice(&message[4..]).unwrap());
                }
            }
            match within("the target's next message", self.recv.read_chunk()).await {
                Ok(Some(chunk)) => self.arrived.extend_from_slice(&chunk),
                Err(defra_pinc::Error::StreamReset { .. }) | Ok(None) => return None,
                Err(error) => panic!("the stream failed: {error}"),
            }
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_upload_closed_without_its_end_message_is_refused_though_every_piece_arrived() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (from, to, caller) = (
                serving(None, None).await,
                serving(None, None).await,
                plain(true).await,
            );
            from.add(&users(0..3)).await;
            let file = export(
                &from.client(&caller, &from.owner, 600),
                BackupExportRequest::default(),
            )
            .await;

            let token = to.owner.token(&to.address, 600);
            let mut upload = Upload::open(&caller, &to.address, token).await;
            for piece in file.chunks(256) {
                upload.piece(piece).await;
            }
            upload.send.finish().await.unwrap();
            let Some(Reply::Error(failure)) = upload.next().await else {
                panic!("a backup with no end message was taken");
            };
            assert_eq!(
                failure,
                Failure {
                    outcome: Some(WriteOutcome::Indeterminate),
                    ..Failure::new(400, "the upload ended before its end message")
                }
            );
            assert!(upload.next().await.is_none());
            caller.shutdown().await.unwrap();
            from.node.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_import_the_core_refuses_tells_a_caller_whose_source_waits() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (to, caller) = (serving(None, None).await, plain(true).await);
            let client = to.client(&caller, &to.owner, 600);
            // The source has nothing more to send and does not end, so only the
            // target can say the import is over.
            let junk =
                stream::iter([Ok::<_, Infallible>(vec![0u8; 64 << 10])]).chain(stream::pending());
            let error = within("the refusal", client.import_backup(None, junk))
                .await
                .unwrap_err();
            let failure = refused(error);
            assert_eq!(failure.status, 400, "{failure:?}");
            assert_eq!(failure.outcome, Some(WriteOutcome::Indeterminate));
            caller.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup")]
fn an_export_is_refused_for_its_permission_before_its_request_is_read() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (target, caller) = (serving(None, None).await, plain(true).await);
            let client = target.client(&caller, &owner(), 600);
            let request = BackupExportRequest {
                format: Some("json".to_owned()),
                ..Default::default()
            };
            let mut export = client.export_backup(request).await.unwrap();
            let denied = refused(
                within("the refusal", export.next())
                    .await
                    .unwrap()
                    .unwrap_err(),
            );
            assert_eq!(
                denied.message,
                "not authorized to perform operation. Permission: backup-export"
            );
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup")]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn a_backup_that_names_a_transaction_is_refused_before_anything_runs() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (to, caller) = (serving(None, None).await, plain(true).await);
            let token = || to.owner.token(&to.address, 600);
            let operations = [
                (
                    StreamOperation::BackupExport(BackupExportRequest::default()),
                    "a backup export cannot run in a transaction",
                ),
                (
                    StreamOperation::BackupExportChain,
                    "an incremental backup export cannot run in a transaction",
                ),
                (
                    StreamOperation::BackupImport { length: None },
                    "a backup import cannot run in a transaction",
                ),
            ];
            for (operation, text) in operations {
                let open =
                    |txn| Upload::open_as(&caller, &to.address, token(), txn, operation.clone());
                let mut stream = open(Some("1")).await;
                let Some(Reply::Error(failure)) = stream.next().await else {
                    panic!("{text}: a call in a transaction was served");
                };
                assert_eq!(
                    (failure.status, failure.message.as_str()),
                    (400, text),
                    "{failure:?}"
                );
            }
            // No id is the same as none: the call is served, and answers.
            let mut served = Upload::open_as(
                &caller,
                &to.address,
                token(),
                Some(""),
                StreamOperation::BackupExport(BackupExportRequest::default()),
            )
            .await;
            assert!(matches!(served.next().await, Some(Reply::Chunk(_))));
            caller.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_upload_with_an_empty_piece_is_refused_as_malformed_before_anything_is_taken() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (to, caller) = (serving(None, None).await, plain(true).await);
            let token = to.owner.token(&to.address, 600);
            let mut upload = Upload::open(&caller, &to.address, token).await;
            upload.piece(&[]).await;
            let Some(Reply::Error(failure)) = upload.next().await else {
                panic!("an empty piece was taken");
            };
            assert_eq!(failure.status, 400, "{failure:?}");
            assert_eq!(
                failure.message,
                "invalid P2P RPC message: a piece of a backup holds no bytes"
            );
            assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
            caller.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}
