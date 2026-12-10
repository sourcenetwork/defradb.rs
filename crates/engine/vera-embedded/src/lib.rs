//! Transports that reach a Vera node hosted in the same process.
//!
//! [`EmbeddedTransport`] carries the vera.rs provider's two channels over the
//! node's in-process method table instead of HTTP and a WebSocket: the
//! submission transport ([`RpcTransport`](vera::vera_rs::RpcTransport)) and
//! the light client's transport
//! ([`AcpTransport`](vera::vera_rs::AcpTransport)). The methods, their
//! limits and their errors are the ones the node's network server gives.
//!
//! Sharing a process is no reason to trust the node: the provider verifies
//! every receipt, proof and header it gets through here against its trusted
//! consensus key, exactly as it does over the network.
//!
//! The node runs its calls on its own runtime. What this crate returns are
//! plain futures that any executor can await.

// The layout of the node's start future is deeper than the default limit.
#![cfg_attr(feature = "node", recursion_limit = "256")]

use std::time::Duration;

use edge::Edge;

mod acp;
mod call;
mod deadline;
mod error;
#[cfg(feature = "node")]
mod host;
mod link;
mod sent;
mod submission;

#[cfg(feature = "node")]
pub use vera_client::HybridTermEvidence;
#[cfg(feature = "node")]
pub use vera_client::{
    administration::{
        external_approval, AdministrationState, DeviceTransportEnrollment, Mldsa65EvidenceStore,
        Mldsa65LiveFinality, Mldsa65ScheduleAnchor,
    },
    devices::DeviceTransportEvidence,
    BlsSigner, VeraClient,
};
#[cfg(feature = "node")]
pub use vera_domain::{
    Block, BlockId, ConsensusPublicKey, FinalityTrust, LightBlock, LightBlockError,
    Mldsa65TransitionTrust,
};
#[cfg(feature = "node")]
pub use vera_domain::{
    HybridDeviceApproval, HybridRpcRequest, HybridRpcRoute, HybridTermCertificate, HybridTermQuery,
};
#[cfg(feature = "node")]
pub use vera_node::{
    home_activation_pin, read_solo_public_genesis, DeviceTransportAnchor, HostTransport,
    Mldsa65ActivationPin, Mldsa65EvidenceArchive, TransportSeed,
};
#[cfg(feature = "node")]
pub use vera_node::{HybridFollowRoute, HybridTermAuthorization};

pub use error::{EmbeddedError, Error, Result};
#[cfg(feature = "node")]
pub use host::{
    home_trust, Deployment, DeviceChange, DeviceTransportEnrollmentContext, HostConfig, HostDevice,
    HostError, HostedNode, SeededPolicy, ThreadBudget,
};
pub use submission::{SubmissionForwardFuture, SubmissionForwarder};
pub use vera::vera_rs::ClientError as SubmissionError;
/// A term change and the certificate that approves it: by a majority of the
/// listed devices ([`TermCertificate::by_devices`], from each device's
/// [`DeviceApproval`], [`term_device_quorum`] of them) or by the account key
/// ([`TermCertificate::by_operators`], from [`TermApproval`]s).
#[cfg(feature = "node")]
pub use vera_domain::{
    term_device_quorum, DeviceApproval, PublicKey, TermApproval, TermCertificate, TermChange,
    TermError, MAX_TERM_DEVICE_APPROVALS,
};
pub use vera_jsonrpc::{LocalRpc, TransportSuite};
/// Administrative requests and their operator approvals.
#[cfg(feature = "node")]
pub use vera_modules::vera::administration::{
    AdministrativeCommand, AdministrativeRequest, OperatorApproval, SignedAdministrativeRequest,
};
#[cfg(feature = "node")]
pub use vera_modules::vera::devices::{DeviceEntry, DeviceSet, DeviceVoterEnrollment};
/// What a host needs to run one of several devices of a deployment: the
/// transport key it may keep in its keystore, the account's devices and why
/// a running node refuses a new list of them, what authorizes a switch of
/// the active device and what a switch reports.
#[cfg(feature = "node")]
pub use vera_node::{
    Contest, Device, DeviceKey, DeviceRefusal, DiscardedSubmission, SoloError, Switching,
    TermAuthorization, TermRefusal,
};

/// The in-process channel to one embedded Vera node.
///
/// It reaches the node that built `rpc` and no other: once that node stops,
/// every call fails with [`EmbeddedError::Stopped`], and a node started in
/// its place needs a transport of its own.
///
/// Every wait for the node has a deadline, the one the network transport in
/// its place has. A submission call waits `request_timeout`. A light client
/// read waits ten seconds and so does establishing the header subscription,
/// as over Backbone's HTTP and WebSocket transport. A wait that ends fails
/// with [`EmbeddedError::Elapsed`]; the node still finishes the method.
#[derive(Clone, Debug)]
pub struct EmbeddedTransport {
    rpc: link::Link,
    request_timeout: Duration,
    edge: Edge,
}

impl EmbeddedTransport {
    /// A transport over `rpc`, the method table of a running node
    /// (`EmbeddedNode::rpc`), whose deadlines run on `edge`'s clock.
    ///
    /// `request_timeout` bounds each submission call, as it does for the
    /// HTTP transport: the provider's `AcpTuning::request_timeout`.
    pub fn new(rpc: LocalRpc, request_timeout: Duration, edge: &Edge) -> Self {
        Self::linked(link::Link::new(rpc, false), request_timeout, edge)
    }

    pub(crate) fn linked(rpc: link::Link, request_timeout: Duration, edge: &Edge) -> Self {
        Self {
            rpc,
            request_timeout,
            edge: edge.clone(),
        }
    }
}
