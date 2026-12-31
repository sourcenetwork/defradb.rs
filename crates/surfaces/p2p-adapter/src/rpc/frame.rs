//! The messages of the P2P RPC: each a four-byte big-endian length and a CBOR
//! body, at most [`MAX_MESSAGE`] bytes.

use std::borrow::BorrowMut;

use db::client::wire::CreateIndexBody;
use defra_pinc::{ProtocolRecvStream, ProtocolSendStream};
use query::error::ErrorAnswer;
use query::txn::WriteOutcome;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use super::access::Access;
use super::network::NetworkOperation;
use super::node::NodeOperation;
use super::sign_wire::Wave;
use super::store_backup::StoreBackupOperation;

/// The version of the messages this node speaks.
pub const VERSION: u32 = 1;

/// The largest message, in bytes.
pub const MAX_MESSAGE: usize = defra_pinc::RPC_MAX_MESSAGE;

/// The largest piece of a result one message carries. Below [`MAX_MESSAGE`], so
/// a large result crosses as many small writes that wait for its reader.
pub(crate) const CHUNK: usize = 1024 * 1024;

/// The first message of a stream. It names no identity, signer or privilege:
/// those come from the token alone. No `Debug`, which would print the token.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call<O = Operation> {
    pub version: u32,
    /// A bare bearer token; an anonymous call has none.
    #[serde(default)]
    pub token: Option<String>,
    /// The transaction the operation runs in, or ends.
    #[serde(default)]
    pub txn: Option<String>,
    pub operation: O,
}

/// The version alone, read before the rest: a call of another version may
/// carry fields this node does not know.
#[derive(Deserialize)]
struct Versioned {
    version: u32,
}

/// One operation of the node API with its arguments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Operation {
    /// A GraphQL query or mutation.
    Graphql {
        query: String,
        #[serde(default)]
        operation_name: Option<String>,
        #[serde(default)]
        variables: Option<serde_json::Value>,
        /// Go's per-operation signing choice.
        #[serde(default)]
        enable_signing: Option<bool>,
    },
    BeginTransaction {
        read_only: bool,
    },
    CommitTransaction,
    DiscardTransaction,
    TransactionOutcome,
    /// The collections an SDL defines; `if_missing` keeps one that exists
    /// with the same definition.
    AddCollection {
        sdl: String,
        #[serde(default)]
        if_missing: bool,
    },
    /// The collection versions the selectors pick.
    GetCollections {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        version_id: Option<String>,
        #[serde(default)]
        collection_id: Option<String>,
        #[serde(default)]
        get_inactive: Option<bool>,
    },
    /// `patch` is the JSON patch as its text or as the array itself.
    PatchCollections {
        patch: serde_json::Value,
        #[serde(default)]
        migration: Option<lens::LensConfig>,
    },
    SetActiveCollection {
        version_id: String,
    },
    TruncateCollection {
        name: String,
        #[serde(default)]
        filter: Truncation,
    },
    PurgeDocuments {
        name: String,
        doc_ids: Vec<String>,
    },
    CollectionExists {
        name: String,
    },
    DeleteCollectionVersions {
        version_ids: Vec<String>,
    },
    DeleteCollections {
        names: Vec<String>,
        #[serde(default)]
        active_only: bool,
    },
    PruneHistory {
        name: String,
    },
    ListActions,
    CreateIndex {
        collection: String,
        index: CreateIndexBody,
    },
    /// One collection's indexes, or every collection's.
    ListIndexes {
        #[serde(default)]
        collection: Option<String>,
    },
    DeleteIndex {
        collection: String,
        name: String,
    },
    AddEncryptedIndex {
        collection: String,
        #[serde(default)]
        field_name: Option<String>,
    },
    ListEncryptedIndexes {
        collection: String,
    },
    ListAllEncryptedIndexes,
    DeleteEncryptedIndex {
        collection: String,
        field: String,
    },
    /// `config` is Go's `LensConfig` as JSON text.
    SetMigration {
        config: String,
    },
    /// `lens` is Go's `model.Lens`.
    AddLens {
        lens: serde_json::Value,
    },
    ListLenses,
    AddView {
        query: String,
        sdl: String,
        #[serde(default)]
        transform: Option<String>,
    },
    /// Restricted to `names`, `name` and the selectors; none of them refreshes
    /// every view.
    RefreshViews {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        names: Option<Vec<String>>,
        #[serde(default)]
        version_id: Option<String>,
        #[serde(default)]
        collection_id: Option<String>,
        #[serde(default)]
        get_inactive: Option<bool>,
    },
    GcDownsampleHistories {
        #[serde(default)]
        names: Option<Vec<String>>,
    },
    /// Policies, document relationships and node access control.
    Access(Access),
    /// The node's own P2P network: its peers, replicators and what it follows.
    Network(NetworkOperation),
    /// The node itself: its version, schema, options and identity, storage
    /// statistics, signed blocks, batch verification, dump and purge.
    Node(NodeOperation),
    /// The store backups in the node's backup directory.
    StoreBackup(StoreBackupOperation),
}

/// Which documents a truncate removes. A filter that is null is a filter the
/// node refuses; it must not read as no filter, which removes every document.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Truncation {
    #[default]
    All,
    Matching(serde_json::Value),
}

impl Truncation {
    pub(crate) fn into_filter(self) -> Option<serde_json::Value> {
        match self {
            Self::All => None,
            Self::Matching(filter) => Some(filter),
        }
    }
}

impl Operation {
    /// Whether the HTTP route of this operation is one a node serves only
    /// with collection management on.
    pub(super) fn manages_collections(&self) -> bool {
        match self {
            Self::CollectionExists { .. }
            | Self::DeleteCollectionVersions { .. }
            | Self::DeleteCollections { .. }
            | Self::PruneHistory { .. }
            | Self::ListActions => true,
            Self::Graphql { .. }
            | Self::BeginTransaction { .. }
            | Self::CommitTransaction
            | Self::DiscardTransaction
            | Self::TransactionOutcome
            | Self::AddCollection { .. }
            | Self::GetCollections { .. }
            | Self::PatchCollections { .. }
            | Self::SetActiveCollection { .. }
            | Self::TruncateCollection { .. }
            | Self::PurgeDocuments { .. }
            | Self::CreateIndex { .. }
            | Self::ListIndexes { .. }
            | Self::DeleteIndex { .. }
            | Self::AddEncryptedIndex { .. }
            | Self::ListEncryptedIndexes { .. }
            | Self::ListAllEncryptedIndexes
            | Self::DeleteEncryptedIndex { .. }
            | Self::SetMigration { .. }
            | Self::AddLens { .. }
            | Self::ListLenses
            | Self::AddView { .. }
            | Self::RefreshViews { .. }
            | Self::GcDownsampleHistories { .. }
            | Self::Access(_)
            | Self::Network(_)
            | Self::Node(_)
            | Self::StoreBackup(_) => false,
        }
    }

    /// Whether this operation may write blocks, which a node in Vera mode signs.
    /// Access control, the state of the P2P network and the node's own
    /// operations are kept outside them. A sync stores blocks other nodes
    /// wrote, as they are.
    pub(super) fn may_write_blocks(&self) -> bool {
        !matches!(
            self,
            Self::Access(_) | Self::Network(_) | Self::Node(_) | Self::StoreBackup(_)
        ) && self.may_write()
    }

    /// Whether losing the answer to this operation leaves something undecided.
    pub(crate) fn may_write(&self) -> bool {
        match self {
            Self::Graphql {
                query,
                operation_name,
                ..
            } => {
                let named = operation_name.as_deref().filter(|name| !name.is_empty());
                query::write_outcome::graphql_is_write(query, named)
            }
            Self::Access(operation) => operation.may_write(),
            Self::Network(operation) => operation.may_write(),
            Self::Node(operation) => operation.may_write(),
            Self::StoreBackup(operation) => operation.may_write(),
            Self::CommitTransaction
            | Self::AddCollection { .. }
            | Self::PatchCollections { .. }
            | Self::SetActiveCollection { .. }
            | Self::TruncateCollection { .. }
            | Self::PurgeDocuments { .. }
            | Self::DeleteCollectionVersions { .. }
            | Self::DeleteCollections { .. }
            | Self::PruneHistory { .. }
            | Self::CreateIndex { .. }
            | Self::DeleteIndex { .. }
            | Self::AddEncryptedIndex { .. }
            | Self::DeleteEncryptedIndex { .. }
            | Self::SetMigration { .. }
            | Self::AddLens { .. }
            | Self::AddView { .. }
            | Self::RefreshViews { .. }
            | Self::GcDownsampleHistories { .. } => true,
            Self::BeginTransaction { .. }
            | Self::DiscardTransaction
            | Self::TransactionOutcome
            | Self::GetCollections { .. }
            | Self::CollectionExists { .. }
            | Self::ListActions
            | Self::ListIndexes { .. }
            | Self::ListEncryptedIndexes { .. }
            | Self::ListAllEncryptedIndexes
            | Self::ListLenses => false,
        }
    }
}

/// What the serving node sends back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Reply {
    /// The whole result: the JSON body the node's HTTP API answers with, empty
    /// for an operation it answers without one.
    Ok(ByteBuf),
    /// One piece of a result too large for one message.
    Chunk(ByteBuf),
    /// The result's last piece was the previous message.
    End,
    Error(Failure),
    /// A subscription or event stream is open: its items follow.
    Ready,
    /// One item of a subscription or event stream: the JSON the HTTP stream
    /// sends as the data of a `next` event.
    Data(ByteBuf),
    /// A subscription lost changes: the caller reads again. No item follows.
    ResyncRequired,
    /// The stream's last message.
    Complete,
    /// The blocks a client-signing stream asks its caller to sign.
    Wave(Wave),
}

/// A failed operation, as the node's HTTP API reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub message: String,
    /// The status the HTTP API answers with.
    pub status: u16,
    #[serde(default)]
    pub code: Option<String>,
    /// What a failed write's commit did.
    #[serde(default)]
    pub outcome: Option<WriteOutcome>,
}

impl Failure {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status,
            code: None,
            outcome: None,
        }
    }
}

impl From<ErrorAnswer> for Failure {
    fn from(answer: ErrorAnswer) -> Self {
        Self {
            status: answer.kind.status(),
            code: answer.kind.code().map(str::to_owned),
            outcome: answer.outcome(),
            message: answer.message,
        }
    }
}

/// A message that could not be sent or read.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// A message of `size` bytes where at most `bound` fit: the protocol's
    /// limit, or less for what the reader is waiting for.
    #[error("P2P RPC message too large: {0} bytes, at most {1}")]
    TooLarge(usize, usize),
    #[error("invalid P2P RPC message: {0}")]
    Codec(#[from] defra_core::Error),
    #[error(transparent)]
    Stream(#[from] defra_pinc::Error),
}

impl FrameError {
    /// Whether a failed read proves that no byte of the peer's came: no reset
    /// of the peer's, no message that cannot be read, no message that ended
    /// half way. One that does not outranks what the request half ended with,
    /// since after a word of the peer no refusal says it ran nothing. A stream
    /// that fails with some of a message already held says so through
    /// [`Reader::holds_bytes`]: this is the error alone.
    pub(crate) fn says_nothing(&self) -> bool {
        match self {
            Self::TooLarge(..) | Self::Codec(_) => false,
            Self::Stream(defra_pinc::Error::UnexpectedEof { received, .. }) => *received == 0,
            Self::Stream(error) => !matches!(error.reach(), defra_pinc::Reach::Reset(_)),
        }
    }
}

impl<O> Call<O> {
    /// Reads a stream's first message, refusing another version by its number
    /// and one that is not a call by why.
    pub(crate) fn decode(body: &[u8]) -> Result<Self, Failure>
    where
        O: DeserializeOwned,
    {
        let invalid = |error: defra_core::Error| {
            Failure::new(400, format!("invalid P2P RPC request: {error}"))
        };
        let Versioned { version } = defra_core::cbor::from_slice(body).map_err(invalid)?;
        if version != VERSION {
            return Err(Failure::new(
                400,
                format!(
                    "unsupported P2P RPC version {version}: this node speaks version {VERSION}"
                ),
            ));
        }
        defra_core::cbor::from_slice(body).map_err(invalid)
    }

    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "a call too large for one frame, which a caller reports as not sent"
        )
    )]
    pub fn encode(&self) -> Result<Vec<u8>, FrameError>
    where
        O: Serialize,
    {
        encode(self)
    }
}

/// `message` as a body that fits one message.
pub(crate) fn encode<T>(message: &T) -> Result<Vec<u8>, FrameError>
where
    T: Serialize,
{
    let body = defra_core::cbor::to_vec(message)?;
    match body.len() > MAX_MESSAGE {
        true => Err(FrameError::TooLarge(body.len(), MAX_MESSAGE)),
        false => Ok(body),
    }
}

pub(crate) async fn write<T>(send: &mut ProtocolSendStream, message: &T) -> Result<(), FrameError>
where
    T: Serialize + Sync,
{
    let framed = framed(encode(message)?);
    Ok(send.write_vec(framed).await?)
}

/// `body` behind its length, which [`encode`] keeps within a `u32`.
fn framed(body: Vec<u8>) -> Vec<u8> {
    let mut framed = Vec::with_capacity(4 + body.len());
    framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
    framed.extend_from_slice(&body);
    framed
}

/// How many bytes a message may hold, asked once its length has arrived.
pub(crate) trait Allowance: FnOnce() -> usize {}

impl<Ask> Allowance for Ask where Ask: FnOnce() -> usize {}

/// Reads the messages of a stream, from its receive half or from a reference
/// to it. A read that is dropped before it is done loses nothing: the next one
/// goes on from the bytes that already arrived.
pub(crate) struct Reader<R = ProtocolRecvStream> {
    recv: R,
    arrived: Vec<u8>,
}

impl<R> Reader<R>
where
    R: BorrowMut<ProtocolRecvStream>,
{
    pub(crate) fn new(recv: R) -> Self {
        Self {
            recv,
            arrived: Vec::new(),
        }
    }

    /// Reads one message. A length above [`MAX_MESSAGE`] is refused before
    /// room for the body is made.
    pub(crate) async fn read<T>(&mut self) -> Result<T, FrameError>
    where
        T: DeserializeOwned,
    {
        self.read_within(|| MAX_MESSAGE).await
    }

    /// Reads one message that may hold at most `most()` bytes, asked once the
    /// length has arrived: what a peer may send can depend on what happened
    /// while it was sending the header. A longer one is refused before its
    /// body is read.
    pub(crate) async fn read_within<T>(&mut self, most: impl Allowance) -> Result<T, FrameError>
    where
        T: DeserializeOwned,
    {
        self.fill(4).await?;
        let length = self.arrived[..4]
            .iter()
            .fold(0, |n, b| n << 8 | *b as usize);
        let bound = most().min(MAX_MESSAGE);
        if length > bound {
            return Err(FrameError::TooLarge(length, bound));
        }
        self.fill(4 + length).await?;
        let rest = self.arrived.split_off(4 + length);
        let message = std::mem::replace(&mut self.arrived, rest);
        Ok(defra_core::cbor::from_slice(&message[4..])?)
    }

    /// Reads until `expected` bytes are here. Room is made as bytes arrive, so
    /// a length announced and never followed costs nothing.
    async fn fill(&mut self, expected: usize) -> Result<(), FrameError> {
        while self.arrived.len() < expected {
            let Some(chunk) = self.recv.borrow_mut().read_chunk().await? else {
                let received = self.arrived.len();
                return Err(defra_pinc::Error::UnexpectedEof { expected, received }.into());
            };
            self.arrived.extend_from_slice(&chunk);
        }
        Ok(())
    }

    /// Whether bytes of a message that is not whole have arrived: the peer
    /// has said something, whatever the stream came to.
    pub(crate) fn holds_bytes(&self) -> bool {
        !self.arrived.is_empty()
    }

    /// The room held for bytes that arrived.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.arrived.capacity()
    }

    /// Waits for the stream's end.
    pub(crate) async fn end(mut self) {
        let _ = self.recv.borrow_mut().read_to_end(0).await;
    }
}

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;
