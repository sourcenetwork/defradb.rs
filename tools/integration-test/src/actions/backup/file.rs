//! What a backup file action needs of the client it runs on.

use crate::client_type::ClientType;
use crate::scenario::Failure;
use crate::test_case::State;

/// A Go node reads and writes a backup on its own host from a path in the
/// request, which the HTTP client does not send.
pub(super) fn refuse_go(state: &State, op: &str) -> crate::Result<()> {
    match state.client_type() {
        ClientType::GoHttp => Err(Failure::unsupported(format!(
            "{op} on a Go node: it takes a file path the HTTP client does not send"
        ))),
        _ => Ok(()),
    }
}
