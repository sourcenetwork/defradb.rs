/// Why a node takes nothing from a peer's policy bundle.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExchangeError {
    /// None of the node's collections uses the policy.
    #[error("policy {0} is not used by this node")]
    PolicyNotUsed(String),
}
