//! Serves the block backups on `/defra/rpc-stream/0.1`: an export is written
//! to the caller as the core makes it, and an import is restored as the
//! caller sends it. `proofs/tla/P2pRpcBackup.tla` specifies when each ends.
//!
//! Every wait for the core, the caller or the network is raced against what
//! ends a stream before its caller leaves: node access control going off, the
//! token's end, the node stopping. What ends a stream is polled first
//! (`backup_pump`). A frame is never cut by that race, only waited for: it is
//! written whole, or the stream is dropped. A frame the node writes is bounded
//! by `WRITE_LIMIT`, and the node holds one piece of the file besides the
//! core's own bounded queue, so a slow reader holds a bounded amount of memory
//! and the rest of the file stays in the core.

use db::backup::ExportOptions;
use db::client::serve::{self, ChainUpload, ExportRequest};
use defra_core::RequestContext;
use defra_pinc::{ProtocolRecvStream, ProtocolSendStream};
use p2p::transport::PeerId;
use serde_bytes::ByteBuf;

use super::backup_core::{of_db, of_import, Caller, ChainSink, Core, ImportSink, Placed};
use super::backup_pump::{self, prefer, pump, Closing, Out, Pumped};
use super::ending::ends;
use super::writing::{finish, refuse, write, Dropped};
use crate::rpc::admission::Admission;
use crate::rpc::dispatch::RpcService;
use crate::rpc::frame::{Call, Failure, Reply};
use crate::rpc::places::Place;
use futures::future::Either;

/// What a block backup call asks for.
pub(super) enum Backup {
    Export(ExportRequest),
    ExportChain,
    Import { length: Option<u64> },
}

impl Backup {
    /// What a call that names a transaction is told: no backup has a form in
    /// one (`defra.net.p2p_rpc.transactions`).
    fn in_a_transaction(&self) -> &'static str {
        match self {
            Self::Export(_) => "a backup export cannot run in a transaction",
            Self::ExportChain => "an incremental backup export cannot run in a transaction",
            Self::Import { .. } => "a backup import cannot run in a transaction",
        }
    }
}

impl RpcService {
    /// The caller of a block backup stream, once the serving rule is asked
    /// again, after the listener for node access control is registered, and
    /// the token is still valid. A call that names a transaction is refused,
    /// an empty id being none.
    async fn open_backup(
        &self,
        peer: &PeerId,
        token: Option<&str>,
        txn: Option<&str>,
        operation: &Backup,
    ) -> Result<RequestContext, Failure> {
        self.serves_peer(peer).await?;
        let context = self.context(peer, token)?;
        if self.database.serves_unguarded(&context).await {
            telemetry::record_p2p_rpc_unguarded_request();
        }
        if txn.is_some_and(|id| !id.is_empty()) {
            return Err(Failure::new(400, operation.in_a_transaction()));
        }
        self.look(&context).await?;
        Ok(context)
    }
}

/// Serves one block backup stream to its end. It takes its place among the
/// node's backups first, before anything reads the store, and keeps it until
/// the work is over: the end or the refusal that is then written to a caller
/// that may read nothing does not hold it.
pub(super) async fn run(
    service: &RpcService,
    edge: &edge::Edge,
    admission: &Admission,
    peer: &PeerId,
    call: Call<Backup>,
    send: &mut ProtocolSendStream,
    recv: &mut ProtocolRecvStream,
) -> Result<(), Dropped> {
    let Call {
        token,
        txn,
        operation,
        ..
    } = call;
    let writes = matches!(operation, Backup::Import { .. });
    let place = match admission.backup(peer, writes) {
        Ok(place) => place,
        Err(failure) => return refuse(edge, send, failure).await,
    };
    // Listening comes before the first look at node access control.
    let watching = service.database.nac_watch();
    let first = watching.as_ref().map(db::nac::NacWatch::listener);
    let opened = service
        .open_backup(peer, token.as_deref(), txn.as_deref(), &operation)
        .await;
    let context = match opened {
        Ok(context) => context,
        Err(failure) => {
            let failure = match writes {
                true => of_import(failure, false),
                false => failure,
            };
            // A peer that reads nothing holds up the write of a refusal for
            // as long as a write may take, so its place is free before it.
            drop(place);
            return refuse(edge, send, failure).await;
        }
    };
    let development = service.database.options().development;
    let closing = ends(edge, &context, watching.as_ref(), first, development);
    let mut session = Session {
        service,
        edge,
        admission,
        context: &context,
        send,
        recv,
        closing: Box::pin(closing),
        place: Some(place),
    };
    match operation {
        Backup::Export(request) => session.export_full(request).await,
        Backup::ExportChain => session.export_chain().await,
        Backup::Import { length } => session.import(length).await,
    }
}

struct Session<'a> {
    service: &'a RpcService,
    edge: &'a edge::Edge,
    admission: &'a Admission,
    context: &'a RequestContext,
    send: &'a mut ProtocolSendStream,
    recv: &'a mut ProtocolRecvStream,
    closing: Closing<'a>,
    /// The place among the node's backups, until the work is over and a
    /// writer or a refusal lets it go.
    place: Option<Place>,
}

impl Session<'_> {
    async fn export_full(&mut self, request: ExportRequest) -> Result<(), Dropped> {
        if let Err(failure) = may_export(self.service, self.context).await {
            return self.refuse(failure).await;
        }
        match serve::export_options(request, None).await {
            Ok(options) => self.export(options).await,
            Err(refusal) => self.refuse(refusal.into()).await,
        }
    }

    /// An incremental export: the caller sends its parent chain first, as the
    /// body of the HTTP export, and keeps its half open once it has sent it.
    async fn export_chain(&mut self) -> Result<(), Dropped> {
        if let Err(failure) = may_export(self.service, self.context).await {
            return self.refuse(failure).await;
        }
        let limits = self.service.backup_limits;
        let client = self.service.client.clone();
        let begun = ChainUpload::begin(
            client.as_ref(),
            self.context,
            limits.size_or(self.admission.chain_spool_bytes()),
        );
        let chain = match prefer(self.closing.as_mut(), begun).await {
            Either::Right(Ok(chain)) => chain,
            Either::Right(Err(refusal)) => return self.refuse(refusal.into()).await,
            Either::Left(reason) => return backup_pump::ended(&mut self.writer(), reason).await,
        };
        let pumped = {
            let mut caller = Caller::new(self.edge, &mut *self.recv, limits);
            pump(ChainSink(chain), &mut caller, &mut self.closing)
                .await
                .0
        };
        let (request, sent) = match pumped {
            Pumped::Whole(chain) => chain,
            Pumped::Failed(failure) => return self.refuse(failure).await,
            Pumped::Gone => return Ok(()),
            Pumped::Ends(reason) => return self.ended(reason).await,
        };
        // The request, the parents and the lists in their headers arrive inside
        // the chain, so they are counted here.
        let longest = request
            .collections
            .len()
            .max(request.parents.len())
            .max(sent.longest_list());
        if let Err(failure) = self.admission.list(longest, false) {
            return self.refuse(failure).await;
        }
        let options = serve::export_options(request, Some(sent));
        match prefer(self.closing.as_mut(), options).await {
            Either::Right(Ok(options)) => self.export(options).await,
            Either::Right(Err(refusal)) => self.refuse(refusal.into()).await,
            Either::Left(reason) => self.ended(reason).await,
        }
    }

    /// Writes the export to the caller piece by piece, then its end. A caller
    /// that leaves drops the core's stream, and its worker then lets go of the
    /// snapshot.
    async fn export(&mut self, options: ExportOptions) -> Result<(), Dropped> {
        let client = self.service.client.clone();
        let (edge, context) = (self.edge, self.context);
        let place = self.place.take();
        let send = &mut *self.send;
        let recv = &mut *self.recv;
        let closing = &mut self.closing;
        let mut left = std::pin::pin!(recv.read_chunk());
        let opening = client.export_backup(context, options);
        let stream = match prefer(closing.as_mut(), prefer(left.as_mut(), opening)).await {
            Either::Left(reason) => {
                return backup_pump::ended(&mut Writer { edge, send, place }, reason).await
            }
            Either::Right(Either::Left(_)) => return Ok(()),
            Either::Right(Either::Right(Ok(stream))) => stream,
            Either::Right(Either::Right(Err(error))) => {
                return Writer { edge, send, place }.refuse(of_db(error)).await;
            }
        };
        let mut out = Writer {
            edge,
            send,
            place: None,
        };
        backup_pump::export(Placed::new(Core(stream), place), &mut out, closing, left).await
    }

    /// Restores the file as the caller sends it, and answers when it is
    /// recorded. Nothing is read before the core allows the import, and a
    /// caller that sends nothing for the idle limit, or too much, or leaves,
    /// stops the import where it is: what it merged stays merged, and
    /// importing again finishes it (`defra.backup.car.import.resume`).
    async fn import(&mut self, length: Option<u64>) -> Result<(), Dropped> {
        let limits = self.service.backup_limits;
        if let Err(refusal) = limits.admit(length) {
            return self.refuse(of_import(refusal.into(), false)).await;
        }
        let client = self.service.client.clone();
        let opening = client.import_backup(self.context);
        let upload = match prefer(self.closing.as_mut(), opening).await {
            Either::Right(Ok(upload)) => upload,
            Either::Right(Err(error)) => {
                return self.refuse(of_import(of_db(error), false)).await;
            }
            Either::Left(reason) => {
                return self
                    .ended(reason.map(|failure| of_import(failure, false)))
                    .await;
            }
        };
        let sink = ImportSink::new(upload, limits, length);
        let (pumped, pushed) = {
            let mut caller = Caller::new(self.edge, &mut *self.recv, limits);
            pump(sink, &mut caller, &mut self.closing).await
        };
        match pumped {
            Pumped::Whole(()) => {
                self.place = None;
                write(self.edge, self.send, &Reply::Ok(ByteBuf::new())).await?;
                finish(self.edge, self.send).await
            }
            Pumped::Failed(failure) => self.refuse(of_import(failure, pushed)).await,
            Pumped::Ends(Some(failure)) => self.refuse(of_import(failure, pushed)).await,
            Pumped::Ends(None) | Pumped::Gone => Ok(()),
        }
    }

    fn writer(&mut self) -> Writer<'_> {
        Writer {
            edge: self.edge,
            send: &mut *self.send,
            place: self.place.take(),
        }
    }

    async fn refuse(&mut self, failure: Failure) -> Result<(), Dropped> {
        self.place = None;
        refuse(self.edge, self.send, failure).await
    }

    async fn ended(&mut self, reason: Option<Failure>) -> Result<(), Dropped> {
        backup_pump::ended(&mut self.writer(), reason).await
    }
}

/// The frames of an export, written to the caller.
struct Writer<'a> {
    edge: &'a edge::Edge,
    send: &'a mut ProtocolSendStream,
    /// The export's place, given back before its end or its failure is written.
    place: Option<Place>,
}

impl Out for Writer<'_> {
    async fn chunk(&mut self, part: &[u8]) -> Result<(), Dropped> {
        write(self.edge, self.send, &Reply::Chunk(ByteBuf::from(part))).await
    }

    async fn end(&mut self) -> Result<(), Dropped> {
        self.place = None;
        write(self.edge, self.send, &Reply::End).await?;
        finish(self.edge, self.send).await
    }

    async fn refuse(&mut self, failure: Failure) -> Result<(), Dropped> {
        self.place = None;
        refuse(self.edge, self.send, failure).await
    }
}

/// Whether the caller may export: the permission, before a byte of the
/// request is read, as over HTTP. The stream's own state is not borrowed
/// across the wait, as it is not shareable between threads.
async fn may_export(service: &RpcService, context: &RequestContext) -> Result<(), Failure> {
    let permission = acp::nac::NodePermission::BackupExport;
    service.check_permission(context, permission).await
}

#[cfg(test)]
#[path = "backup_serve_tests.rs"]
mod tests;
