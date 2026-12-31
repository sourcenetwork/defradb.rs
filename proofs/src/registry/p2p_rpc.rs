use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover. Each model is anchored on the code
/// that serves what it specifies, or on the code it builds on.
pub(super) const CRATES: &str = "pinc, db, identity, p2p-adapter, defra-node, http, cli, ffi";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "P2P RPC",
        name: "INV_ForwardedOnlyPermitted / INV_ServedOnlyUnderNac / INV_WritersHoldPermission / INV_CommitHoldsPermission / INV_RenewHoldsPermission / INV_RenewersNotDenied / INV_CommittedUnderNac / INV_RefusedOnlyWhenOff / INV_NoPeerClaimsNode / INV_AudienceIsTarget / INV_AnonNeverNode / INV_NodeNeverSigns / INV_EffectOnlyAllowed / INV_AllOrNothing / INV_CommitStands / INV_ReplyToOwnStream",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/rpc/dispatch.rs RpcService; crates/surfaces/p2p-adapter/src/rpc/schema.rs run_schema; crates/surfaces/p2p-adapter/src/rpc/access.rs run_access; crates/surfaces/p2p-adapter/src/rpc/network.rs run_network; crates/surfaces/p2p-adapter/src/rpc/node.rs run_node; crates/surfaces/p2p-adapter/src/rpc/serve.rs RpcSlot; crates/building-blocks/identity/src/auth/authenticate.rs authenticate_signing_key_only; crates/database/db/src/access/nac.rs check_required_node_permissions, require_node_acp_in_txn, check_node_permissions_as, check_node_permissions_in_txn; crates/database/db/src/client/serve/node_access.rs enable_node_acp; crates/database/db/src/nac/toggle.rs re_enable_as",
        model_ref: "MC_P2pRpcRequest_{Green,Green_Unset,Green_Off,Green_Dev,Green_DevOff,Green_DevSetup,Red_Split,Red_Startup,Red_StartupOff,Red_NodeFirst,Red_OpenSkips,Red_SetupClaims,Red_RenewSkips,Red_RenewByAnyone,Red_RenewByOwner,Red_StatusOnly,Red_IgnoreGrants,Red_AnyAudience,Red_AnonAsNode,Red_NodeSigns,Red_EdgeOnly,Red_EffectFirst,Red_PerPart,Red_Undo,Red_ReplyByPeer,Red_NoForward}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "P2P RPC",
        name: "INV_OnlyItsParty / INV_PeerCap / INV_TotalCap / INV_LeaseExact / INV_SweepsOnlyPeers / PROP_RemoteEnds",
        axis: Tla,
        anchor: "crates/database/db/src/txn/owner/mod.rs Owners; crates/database/db/src/txn/registry/caller.rs Caller; crates/database/db/src/txn/registry/peers.rs PeerTransactions, PeerLease; crates/database/db/src/txn/registry/cleanup.rs start_peer_transaction_cleanup",
        model_ref: "MC_P2pRpcTransactions_{Green,Green_Ends,Green_Embedder,Red_IdentityOnly,Red_AnonShared,Red_CapByIdentity,Red_NoTotal,Red_LeakOnFail,Red_FreeOnPutBack,Red_OpenFinish,Red_NoSweep,Red_OpenToAll,Red_SweepsLocal,Red_DropsNamed}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "P2P RPC",
        name: "INV_NothingSentUnauthorized / INV_EndSaysWhy / PROP_BlamesNacOnlyWhenOff / PROP_OpensOnlyAllowed / PROP_ExpiryEnds / PROP_NacOffEnds",
        axis: Tla,
        anchor: "crates/database/db/src/stream/delivery/graphql.rs graphql; crates/database/db/src/stream/delivery/event_bus.rs events; crates/database/db/src/nac/watch.rs NacWatch; crates/database/db/src/nac/mod.rs NacManager; crates/database/db/src/nac/news.rs News; crates/database/db/src/nac/toggle.rs disable_as, re_enable_as; crates/surfaces/p2p-adapter/src/rpc/stream/ending.rs ends; crates/surfaces/p2p-adapter/src/rpc/stream/serve.rs serve_watch, deliver; crates/surfaces/p2p-adapter/src/rpc/stream/open.rs open_watch",
        model_ref: "MC_P2pRpcSubscription_{Green,Red_NoTimer,Red_LookFirst,Red_TellFirst,Red_SilentPurge,Red_ForgetOff,Red_LookNow,Red_OpenAnyway,Red_SilentEnd,Red_WrongReason,Red_StaleCopy,Red_FreshContext,Red_DroppedCaller}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "P2P RPC",
        name: "INV_PeerCap / INV_TotalCap / INV_PlacesExact / INV_BackupPeerCap / INV_BackupTotalCap / INV_BackupPlacesExact / INV_RefusedReadNothing / INV_LongNeverBlocksCalls",
        axis: Tla,
        anchor: "crates/database/pinc/src/stream_protocols.rs DefraProtocol, Registered, StreamPlace; crates/database/pinc/src/serve.rs serve_stream; crates/surfaces/p2p-adapter/src/rpc/places.rs PeerPlaces, Place; crates/surfaces/p2p-adapter/src/rpc/admission.rs Admission; crates/surfaces/p2p-adapter/src/rpc/stream/backup_serve.rs run; crates/surfaces/p2p-adapter/src/rpc/stream/backup_core.rs Placed; crates/surfaces/p2p-adapter/src/rpc/dispatch.rs RpcService",
        model_ref: "MC_P2pRpcStreamCaps_{Green,Red_NoPeerCap,Red_NoTotal,Red_KeepFirst,Red_Leak,Red_OneTag,Red_OneTotal,Red_NoBackupPeer,Red_NoBackupTotal,Red_BackupLeak,Red_CreateLeak,Red_ReadFirst}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "P2P RPC",
        name: "INV_NoStartAfterLeft / INV_NoHalfMerged / INV_BegunIsMergedOrMid",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/transport_version_syncer.rs DbTransportVersionSyncer::sync, Leaving; crates/surfaces/p2p-adapter/src/rpc/dispatch.rs RpcService",
        model_ref: "MC_P2pRpcVersionSync_{Green,Red_NoCheck,Red_NeverTold,Red_CutMidVersion}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "P2P RPC",
        name: "INV_OwnStream / INV_OwnKey / INV_NoCommitAfterCut / INV_CommitUnderNac",
        axis: Tla,
        anchor: "crates/database/db/src/stream/signing/serve.rs serve; crates/database/db/src/stream/signing/waves.rs SigningWaves; crates/surfaces/p2p-adapter/src/rpc/stream/sign_serve.rs run; crates/surfaces/p2p-adapter/src/rpc/stream/sign_transport.rs inbound; crates/database/pinc/src/stream_protocols.rs StreamHandler",
        model_ref: "MC_P2pRpcSigning_{Green,Red_BySessionId,Red_AnyKey,Red_LateAnswer,Red_NoRecheck}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "P2P RPC",
        name: "INV_RecordedAfterEnd / INV_WholeIsWhole / INV_TellsBeforeEnd / INV_EndedHoldsNothing / INV_NoWorkAfterOff",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/rpc/stream/backup_pump.rs pump, export; crates/surfaces/p2p-adapter/src/rpc/stream/backup_serve.rs Session; crates/surfaces/p2p-adapter/src/rpc/stream/backup_client.rs RpcClient::import_backup, RpcExport::next; crates/database/db/src/backup/car_import/upload.rs BackupUpload::stopped, finish",
        model_ref: "MC_P2pRpcBackup_{Green,Red_RecordOnCut,Red_CutIsEnd,Red_ReadOnToEnd,Red_LeaveKeeps,Red_WorkFirst}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "P2P RPC",
        name: "read4_prefix4 / readFrame_frame / readFrame_refuses_over_cap / decodeCall_encode / decodeCall_left_out / decodeCall_refuses_unknown / decodeCall_refuses_repeat / decodeFailure_refuses_unknown / decodeFailure_refuses_repeat / decodeAsk_encode / decodeFailure_encode / decodeFailure_left_out / decodeReply_encode / pieces_bounded / large_result_arrives / cut_result_is_none / writeFrame_refuses_over_cap / writeFrame_reads_back / readItems_map_bytes / decodeNumbered_encode / decodeNumbered_refuses_unknown / decodeNumbered_refuses_repeat / a_wave_is_no_requester_message / signatures_are_no_reply / collectAsk_sendUpload / large_upload_arrives / cut_upload_is_none / a_signature_is_no_upload_piece / after_a_frame_the_answer_is_lost / an_unlisted_write_may_have_run / a_write_is_aborted_only_by_the_list / bytes_outrank_a_refusal / a_frame_outranks_a_refusal / a_reset_outranks_a_refusal / a_quiet_read_takes_the_refusal",
        axis: Lean,
        anchor: "crates/surfaces/p2p-adapter/src/rpc/frame.rs Call, Reply, Failure, write, read; crates/surfaces/p2p-adapter/src/rpc/sign_wire.rs Wave, Signatures, Ask; crates/surfaces/p2p-adapter/src/rpc/stream/sign_transport.rs sink; crates/surfaces/p2p-adapter/src/rpc/stream/sign_client.rs client_sign; crates/surfaces/p2p-adapter/src/rpc/stream/backup_wire.rs Upload; crates/surfaces/p2p-adapter/src/rpc/stream/backup_core.rs Caller; crates/surfaces/p2p-adapter/src/rpc/serve.rs write_result; crates/surfaces/p2p-adapter/src/rpc/client.rs RpcClient, open_failed, lost_reading, stopped, read_stopped; crates/database/pinc/src/error.rs Error::reach; crates/database/pinc/src/wire.rs length_prefix; crates/database/pinc/src/serve.rs admit",
        model_ref: "P2pRpcFrame (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
