//! The digest a request-bound delegation names, as the provider reports its
//! failures.

use crate::PolicyCommand;

/// [`vera_delegation::request_digest`], failing as a [`crate::ProviderError`].
pub fn request_digest(command: &PolicyCommand<'_>) -> crate::Result<[u8; 32]> {
    Ok(vera_delegation::request_digest(command)?)
}
