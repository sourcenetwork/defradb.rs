//! What a session accepts as its start.

use std::sync::Arc;

use identity::Did;
use query::QueryLimits;

use super::SessionStart;

/// Why a session does not take a start. [`serve`](super::serve) tells its
/// client of an invalid key and ends the session without a frame for the
/// others; a surface that asks [`check_start`] first can tell them all.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartRefusal {
    /// The request is not one of the writes a session signs.
    #[error(
        "client signing takes one unencrypted mutation: a create of one or more documents, \
         or an update or delete of a single document"
    )]
    Mutation,
    /// The public key is not an Ed25519 key in lowercase hex: the hex text is
    /// what every block the session signs records as its signer, and so what a
    /// created document's ID is made of, so one key has one spelling.
    #[error("the public key is not valid: client signing takes an Ed25519 public key in hex")]
    InvalidKey,
    /// The key is a valid one, but another identity's.
    #[error("the public key is not the caller's: client signing signs with the caller's own key")]
    NotCallers,
}

/// Whether the session may run `start`: one unencrypted create of one or
/// more documents, or one update or delete of a single document.
fn accepted_mutation(start: &SessionStart, limits: QueryLimits) -> bool {
    let variables = match &start.variables {
        Some(serde_json::Value::Object(map)) => {
            Some(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        }
        None => None,
        _ => return false,
    };
    let Ok(query::query_parse::ParsedOperation::Mutation {
        mutations,
        explain: None,
        ..
    }) = query::query_parse::parse_request_with_limits(
        &start.query,
        variables.as_ref(),
        start.operation_name.as_deref(),
        limits,
    )
    else {
        return false;
    };
    mutations.len() == 1
        && mutations[0].encryption().is_none()
        && match mutations[0].mutation_type {
            query::MutationType::Add => !mutations[0].create_input.is_empty(),
            query::MutationType::Update => {
                super::update::single_document_target(&mutations[0]).is_some()
                    && !mutations[0].update_input.is_empty()
            }
            query::MutationType::Delete => {
                super::delete::single_document_target(&mutations[0]).is_some()
            }
            _ => false,
        }
}

/// The key `start` signs with, when the session takes the start for `caller`:
/// its request is a write the session signs, and its key is the caller's own.
/// The first refusal is the one returned, in that order.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the refusal a surface tells its client as the session's own, before a frame"
    )
)]
pub fn check_start(
    start: &SessionStart,
    caller: &Did,
    limits: QueryLimits,
) -> Result<Arc<dyn crypto::PublicKey>, StartRefusal> {
    if !accepted_mutation(start, limits) {
        return Err(StartRefusal::Mutation);
    }
    let public =
        crypto::public_key_from_canonical_hex(crypto::KeyType::Ed25519, &start.public_key_hex)
            .ok_or(StartRefusal::InvalidKey)?;
    let public: Arc<dyn crypto::PublicKey> = Arc::from(public);
    match public.did().ok().as_deref() == Some(caller.as_str()) {
        true => Ok(public),
        false => Err(StartRefusal::NotCallers),
    }
}

#[cfg(test)]
#[path = "../../../tests/stream/signing_start.rs"]
mod tests;
