mod backup;
mod blob_edit;
mod blob_get;
mod blob_upload;
mod block;
mod collection;
mod compiled_queries;
mod dac;
mod document;
mod embedding;
mod encrypted_index;
mod expect;
mod expect_log;
mod graphql_get;
mod http_auth;
mod hub;
mod index;
mod lens;
mod link;
mod list_actions;
mod nac;
mod node;
mod openapi_document;
mod parallel;
mod peer;
mod piece_gc;
mod query;
mod replicator;
pub mod shared;
mod storage_stats;
pub mod stream;
pub mod topic;
mod txn;
mod vector_codes_only;
mod view;
mod view_sync;
mod wait;

pub use backup::*;
pub use blob_edit::*;
pub use blob_get::*;
pub use blob_upload::*;
pub use block::*;
pub use collection::*;
pub use compiled_queries::{CompiledQueryFiles, CompiledQueryReport};
pub use dac::*;
pub use document::*;
pub use embedding::*;
pub use encrypted_index::*;
pub use expect_log::ExpectLog;
pub use graphql_get::GraphqlGet;
pub use http_auth::HttpAuth;
pub use hub::{
    CliHub, HubSignal, StartCliHub, StopCliHub, WaitForCliHubCarriers, WaitForCliHubRefusal,
};
pub use index::*;
pub use lens::*;
pub use link::{
    LinkCutNextOpen, LinkFailNextOpen, LinkHandles, LinkInRange, LinkOutOfRange, LinkReportedAgain,
    PeerPath,
};
pub use list_actions::ListActions;
pub use nac::*;
pub use node::*;
pub use openapi_document::OpenApiDocument;
pub use parallel::Parallel;
pub use peer::*;
pub use piece_gc::*;
pub use query::*;
pub use replicator::*;
pub use storage_stats::StorageStats;
pub use stream::{
    AllowStreamPeer, DenyStreamPeer, NewStreamNode, OpenStream, ReadKeptStream,
    UnblockStreamHandlers,
};
pub use topic::{PublishP2pTopic, ReceiveP2pTopic, SubscribeP2pTopic};
pub use txn::*;
pub use vector_codes_only::{NodeLayout, VectorNodeLayout};
pub use view::*;
pub use view_sync::*;
pub use wait::Wait;

use serde::{Deserialize, Serialize};
use testo::derive::Action;
use testo::prelude::*;

use crate::client_type::ClientType;
use crate::clients::{Cli, Http};
use crate::test_case::State;

/// Builds [`Actions`] from two lists. Each action in the first runs with its
/// own body for every client: it gets an `Http…` and a `Cli…` variant, which
/// compile only once the action implements `HttpRun` and `CliRun`, and the
/// arm that swaps it for the client's version. An action in the second list
/// runs the same way under every client.
macro_rules! client_actions {
    (clients: [$($client:ident),* $(,)?], shared: [$($shared:ident),* $(,)?] $(,)?) => {
        paste::paste! {
            $(
                pub type [<Http $client>] = Http<$client>;
                pub type [<Cli $client>] = Cli<$client>;
            )*

            /// Every action a test can run, named after the action Go's suite has for it.
            // This is the scenario wire format; boxing a shared action would
            // change every typed constructor without changing what tests hold.
            #[allow(clippy::large_enum_variant)]
            #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Action)]
            #[TState = "State"]
            pub enum Actions {
                $(
                    $client($client),
                    [<Http $client>]([<Http $client>]),
                    [<Cli $client>]([<Cli $client>]),
                )*
                $($shared($shared),)*
            }

            impl Actions {
                /// The version of this action `client` runs, when it has its own.
                fn swap(&self, client: ClientType) -> Option<Self> {
                    match (client, self) {
                        $(
                            (ClientType::RustHttp | ClientType::GoHttp, Self::$client(action)) => {
                                Some(Self::[<Http $client>](Http(action.clone())))
                            }
                            (ClientType::Cli, Self::$client(action)) => {
                                Some(Self::[<Cli $client>](Cli(action.clone())))
                            }
                        )*
                        _ => None,
                    }
                }

                /// The action a client's version wraps.
                pub fn base(&self) -> Option<Self> {
                    match self {
                        $(
                            Self::[<Http $client>](Http(action)) | Self::[<Cli $client>](Cli(action)) => {
                                Some(Self::$client(action.clone()))
                            }
                        )*
                        _ => None,
                    }
                }
            }
        }
    };
}

client_actions! {
    clients: [
        ActivePeers,
        AddCollection,
        AddCollectionSubscription,
        AddDACActorRelationship,
        AddDACPolicy,
        AddDoc,
        AddDocClientSigned,
        AddDocumentSubscription,
        AddLens,
        AddNACActorRelationship,
        AddNACCollectionRelationship,
        AddReplicator,
        AddView,
        ChangeNACSourcePermission,
        CompactBackup,
        CompareBackups,
        ConfigureMigration,
        ConnectPeers,
        DeleteCollection,
        DeleteCollectionSubscription,
        DeleteDACActorRelationship,
        DeleteDoc,
        DeleteDocumentSubscription,
        DeleteEncryptedIndex,
        DeleteIndex,
        DeleteNACActorRelationship,
        DeleteNACCollectionRelationship,
        DeleteReplicator,
        DeleteWithFilter,
        DisableNAC,
        DisconnectPeers,
        ExplainNACSubject,
        ExportBackup,
        GetCollections,
        GetNACStatus,
        GetNodeIdentity,
        HttpAuth,
        ImportBackup,
        InspectBackup,
        IntrospectionRequest,
        ListActions,
        ListEncryptedIndexes,
        ListIndexes,
        ListLenses,
        ListP2PCollections,
        ListP2PDocuments,
        ListReplicators,
        ManagePeerCollections,
        NewEncryptedIndex,
        NewIndex,
        NodeOptions,
        OpenApiDocument,
        PatchCollection,
        PeerInfo,
        PrintDump,
        PruneHistory,
        PurgeDocs,
        ReEnableNAC,
        ReadBackup,
        RefreshViews,
        Request,
        SetActiveCollectionVersion,
        SyncBranchableCollection,
        SyncCollectionVersions,
        SyncDocs,
        Truncate,
        TxnBegin,
        TxnCommit,
        TxnDiscard,
        TxnOutcome,
        UpdateDoc,
        UpdateWithFilter,
        VerifyBackup,
        VerifyBlockSignature,
    ],
    shared: [
        ExpectLog,
        StageDocSync,
        ParkedChunkReplay,
        ReceiveCollectionVersion,
        LensFile,
        CorruptCollectionDefinition,
        StartCliHub,
        StopCliHub,
        WaitForCliHubRefusal,
        LinkCutNextOpen,
        LinkFailNextOpen,
        LinkHandles,
        LinkInRange,
        LinkOutOfRange,
        LinkReportedAgain,
        PeerPath,
        WaitForCliHubCarriers,
        ArmCommitFault,
        StorageStats,
        BlobEdit,
        BlobGet,
        BlobUpload,
        PieceGc,
        CreateStoreBackup,
        ListStoreBackups,
        PurgeStoreBackups,
        RestoreStoreBackup,
        CutStoreRestoreShort,
        VectorNodeLayout,
        CompiledQueryFiles,
        CompiledQueryReport,
        Connect,
        Parallel,
        HoldReplicatorChange,
        WhileReplicatorChangeHeld,
        AbandonReplicatorRemoval,
        AllowStreamPeer,
        DenyStreamPeer,
        PublishP2pTopic,
        ReceiveP2pTopic,
        SubscribeP2pTopic,
        NewStreamNode,
        OpenStream,
        PushCommit,
        PushLosingUpdate,
        ReadKeptStream,
        UnblockStreamHandlers,
        Await,
        GraphqlGet,
        Benchmark,
        BlsBearer,
        PivBearer,
        PivSlot,
        ClientSigningSession,
        Close,
        DamageBackup,
        ConvertGoStore,
        CrashCommit,
        EmbeddingModel,
        ListAllEncryptedIndexes,
        NewNode,
        NodeVersion,
        ObserveDocumentAccess,
        HoldCommit,
        Kill,
        KillWhileReading,
        ReleaseCommit,
        Purge,
        WaitMergeHeld,
        WaitCompiledQueryHeld,
        ExpectHeldCompiledQueryRan,
        ExpectHeldMergesEnded,
        ReleaseMerges,
        SaveDocs,
        Restart,
        Start,
        SubscriptionRequest,
        SyncCounters,
        Wait,
        WaitForBlocks,
        BlocksAbsent,
        LeaveUnsettled,
        WaitForIndexReady,
        WaitForPeersEvents,
        WaitForSESync,
        WaitForSync,
        AddViewToSync,
        ExpectViewPushRefused,
        ExpectViewStatus,
        ReceiveView,
        SyncView,
        ExpectCrowdedTreeWalked,
        ExpectForgedHistoryTaken,
        ExpectJunkItemsTaken,
        ExpectHeldViewPushes,
        ExpectPushUnanswered,
        HoldViewPushes,
        OpenViewPull,
        ReadForeignBlock,
        ReadViewPull,
        ServeCrowdedTree,
        ServeForgedHistory,
        ServeJunkItems,
        StallVersions,
        WaitForGroupHeads,
        WaitForViewBuild,
    ],
}

impl Actions {
    /// This action as `client` runs it: its own version for that client when
    /// it has one, and a parallel group with each child swapped.
    pub(crate) fn for_client(&self, client: ClientType) -> Self {
        match self {
            Self::Parallel(group) => Self::Parallel(Parallel {
                actions: group.actions.iter().map(|a| a.for_client(client)).collect(),
                ..group.clone()
            }),
            Self::WhileReplicatorChangeHeld(held) => {
                Self::WhileReplicatorChangeHeld(WhileReplicatorChangeHeld {
                    actions: held.actions.iter().map(|a| a.for_client(client)).collect(),
                    ..held.clone()
                })
            }
            other => other.swap(client).unwrap_or_else(|| other.clone()),
        }
    }
}
