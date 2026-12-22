use std::time::Duration;

use crate::Result;

// Remote header clients need the ten-second idle heartbeat. Device-local
// homes refresh evidence on demand. Budget five more seconds for delivery and verification.
const MIN_TRUST_PERIOD: Duration = Duration::from_secs(10 + 5);

/// Tuning parameters for ACP network calls and verified revisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpTuning {
    pub request_timeout: Duration,
    pub receipt_timeout: Duration,
    /// Longest wait between two asks for a submission's receipt when no new
    /// finalized header arrives. A new header ends the wait sooner. Values
    /// below 5 ms are taken as 5 ms.
    pub receipt_fallback: Duration,
    /// Exclusive age limit of the authenticated revision backing a decision.
    /// Defaults to five minutes, raised from the light client's prior 30-second
    /// default. The minimum is fifteen seconds.
    pub trust_period: Duration,
}

impl AcpTuning {
    /// Validate the age limit before opening a connection to Vera.
    pub fn validate_trust_period(trust_period: Duration) -> Result<()> {
        if trust_period < MIN_TRUST_PERIOD {
            return Err(crate::ProviderError::Config(format!(
                "Vera trust period must be at least {} seconds",
                MIN_TRUST_PERIOD.as_secs()
            )));
        }
        Ok(())
    }
}

impl Default for AcpTuning {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(5),
            receipt_timeout: Duration::from_secs(30),
            receipt_fallback: Duration::from_millis(200),
            trust_period: Duration::from_secs(300),
        }
    }
}
