//! App-supplied validation of replicated composites in collections the app
//! has claimed, and re-drive of the composites it defers.

mod awaited;
mod deferred;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod deferred_conformance_tests;
mod judge;
mod local_commit;
mod redriven;
mod signature;
mod sweep;
mod validator;
mod verdict;
mod view;
mod view_index;

pub use awaited::Awaited;
pub(crate) use awaited::{is_immutable_scalar_field, Deferral, WaitKey};
pub(crate) use deferred::DeferredMerges;
pub use deferred::{
    MAX_AWAITED_PER_COMPOSITE, MAX_DEFERRED_COMPOSITES, MAX_WAITERS_PER_DEPENDENCY, REDRIVE_BUDGET,
};
pub(crate) use judge::{block_link_keys, GovernedFrame, Judgement};
pub use local_commit::LocalCommitRelease;
pub use redriven::{RedrivenMerge, RedrivenMergeSink};
pub use signature::SignatureStatus;
#[cfg(feature = "p2p")]
pub use sweep::run_governance_sweep;
#[cfg(all(not(target_arch = "wasm32"), feature = "p2p"))]
pub use sweep::start_governance_sweep;
pub use sweep::{SWEEP_BUDGET, SWEEP_INTERVAL};
pub use validator::{MergeCandidate, MergeGovernance, MergeValidator};
pub use verdict::MergeVerdict;
pub(crate) use view::DbMergeView;
pub use view::{FieldValue, MergeView};
