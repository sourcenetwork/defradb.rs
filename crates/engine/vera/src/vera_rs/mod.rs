mod bearer;
#[cfg(not(target_arch = "wasm32"))]
mod client;
mod command_digest;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod delegation_parity;
#[cfg(not(target_arch = "wasm32"))]
mod follow;
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub mod header_catchup;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod later_links;
#[cfg(not(target_arch = "wasm32"))]
mod outcome_note;
#[cfg(not(target_arch = "wasm32"))]
mod policy_id;
#[cfg(not(target_arch = "wasm32"))]
mod provider;
#[cfg(not(target_arch = "wasm32"))]
mod provider_commands;
#[cfg(not(target_arch = "wasm32"))]
mod receipt_wait;
#[cfg(not(target_arch = "wasm32"))]
mod transport;
#[cfg(not(target_arch = "wasm32"))]
mod worker;

#[cfg(not(target_arch = "wasm32"))]
use vera_delegation::{abi, policy_cmd, signer};

pub use vera_delegation::did_spelling;

#[cfg(not(target_arch = "wasm32"))]
pub use acp_light_client::{
    AcpLightClient, AcpTransport, FreshnessPolicy, HeaderStream, TransportError,
};
pub use bearer::{
    caller_delegation, request_delegation, request_delegation_at, BearerError,
    CallerDelegationError, RequestBinding, MAX_REQUEST_LIFETIME,
};
#[cfg(not(target_arch = "wasm32"))]
pub use client::{ClientError, VeraRsClient};
pub use command_digest::request_digest;
#[cfg(not(target_arch = "wasm32"))]
pub use policy_id::predict_policy_id;
#[cfg(not(target_arch = "wasm32"))]
pub use provider::{
    decode_consensus_key, ConsensusKeyError, ForeignProvider, GenesisSource, HomeStateListener,
    Mldsa65FinalityConfig, SealedBulletinCommand, SealedBulletinConfirmation, SealedBulletinError,
    SealedBulletinFence, SealedBulletinPublication, VeraRsProvider,
};
#[cfg(not(target_arch = "wasm32"))]
pub use transport::RpcTransport;
#[cfg(not(target_arch = "wasm32"))]
pub use vera_client::bulletin::sealed::{DeviceEncryptionKey, ReaderPossession, SealedPost};
pub use vera_delegation::signer::{
    signature_from_der, DelegationAlgorithm, DelegationSigner, Ed25519Signer, P256Signer,
    Secp256k1Signer, SignerError,
};
#[cfg(not(target_arch = "wasm32"))]
pub use worker::NativeWorker;

#[cfg(not(target_arch = "wasm32"))]
/// Shared authenticated RPC routing for embedded backup clients.
pub use vera_client::HybridRpcEndpoint;

#[cfg(not(target_arch = "wasm32"))]
mod foreign_home_trust;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_home;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_home_state;
#[cfg(not(target_arch = "wasm32"))]
pub use foreign_home_trust::ForeignHomeTrust;
#[cfg(not(target_arch = "wasm32"))]
mod home_trust;
#[cfg(not(target_arch = "wasm32"))]
pub use home_trust::HomeTrust;
