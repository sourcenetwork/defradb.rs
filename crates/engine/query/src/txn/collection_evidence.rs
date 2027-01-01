//! What a remote document ACP answered about a collection object a request
//! joins, read at the network edge and bound to the request it was read for.
//!
//! A provider that cannot join the transaction (vera.rs) is asked before the
//! transaction. Its answer is used only for the request it was read for: the
//! same policy, resource, collection ID, caller, mode, expected owner and
//! provider home. That key is the exact request bytes, so an answer read for
//! another request is never found for this one, and an explicit transaction
//! keeps the request with its answer for its commit to confirm
//! ([`super::ObservedOwners`]). Modeled by
//! proofs/lean/BranchableCollectionRegistration.lean (`EvidenceKey`,
//! `decideWithEvidence`) and proofs/tla/BranchableCollectionJoin.tla.

use std::sync::Arc;

use acp::DocumentACP;
use serde_json::Value;

use crate::prepared::{PreparedInputKind, PreparedInputRequest};

/// The operation a collection registration observation is requested as.
pub const COLLECTION_REGISTRATION: &str = "collection-registration";

/// The mode a join's evidence is read under.
pub const JOIN_EXISTING: &str = "join-existing";

/// Everything one observation is read for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectionEvidenceKey<'a> {
    pub policy_id: &'a str,
    pub resource_name: &'a str,
    pub collection_id: &'a str,
    pub caller: &'a str,
    pub mode: &'a str,
    pub expected_owner: Option<&'a str>,
    pub provider_home: &'a str,
}

impl CollectionEvidenceKey<'_> {
    /// The prepared-input request of this key: its exact bytes name every
    /// field, with the bearer the caller presents to the provider.
    pub fn request(&self, bearer: Option<&str>) -> PreparedInputRequest {
        let fields = Value::Array(vec![
            Value::from(self.caller),
            Value::from(COLLECTION_REGISTRATION),
            Value::from(self.policy_id),
            Value::from(self.resource_name),
            Value::from(self.collection_id),
            bearer.map(Value::from).unwrap_or(Value::Null),
            Value::from(self.mode),
            self.expected_owner.map(Value::from).unwrap_or(Value::Null),
            Value::from(self.provider_home),
        ]);
        PreparedInputRequest::new(
            PreparedInputKind::AcpDecision,
            fields.to_string().into_bytes(),
        )
    }
}

/// Whether `fields`, a prepared ACP request, asks for a collection
/// registration observation.
pub(crate) fn is_collection_registration(fields: &[Value]) -> bool {
    fields.get(1).and_then(Value::as_str) == Some(COLLECTION_REGISTRATION)
}

fn invalid() -> acp::Error {
    acp::Error::Serialization("invalid prepared collection registration request".into())
}

/// Read `request`'s observation from the provider: the answer its exact
/// bytes stand for, the same at the first read and at every confirmation. The
/// answer carries the home that gave it, so a policy routed to another home
/// since the request was made never confirms an answer of the old one.
pub async fn observe_collection_registration(
    acp: &Arc<dyn DocumentACP>,
    request: &PreparedInputRequest,
) -> acp::Result<Arc<[u8]>> {
    let fields: Vec<Value> =
        serde_json::from_slice(request.exact_request()).map_err(|_| invalid())?;
    if !is_collection_registration(&fields) {
        return Err(invalid());
    }
    let field = |index: usize| {
        fields
            .get(index)
            .and_then(Value::as_str)
            .ok_or_else(invalid)
    };
    let (caller, policy, resource, object) = (field(0)?, field(2)?, field(3)?, field(4)?);
    let bearer = fields.get(5).and_then(Value::as_str).map(str::to_owned);
    let observation =
        acp::with_request_bearer(acp, Some(caller.to_owned()), bearer, |acp| async move {
            acp.observe_registration(policy, resource, object).await
        })
        .await?;
    Ok(Arc::from(serde_json::to_vec(&observation)?))
}

/// The observation `answer` holds, when it is one.
pub fn decode_collection_registration(answer: &[u8]) -> acp::Result<acp::RegistrationObservation> {
    Ok(serde_json::from_slice(answer)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key<'a>() -> CollectionEvidenceKey<'a> {
        CollectionEvidenceKey {
            policy_id: "policy",
            resource_name: "resource",
            collection_id: "collection",
            caller: "did:key:caller",
            mode: JOIN_EXISTING,
            expected_owner: Some("did:key:owner"),
            provider_home: "",
        }
    }

    #[test]
    fn a_request_differs_when_any_field_of_its_key_does() {
        let base = key().request(None);
        assert_eq!(base, key().request(None));
        let changed = [
            CollectionEvidenceKey {
                policy_id: "other",
                ..key()
            },
            CollectionEvidenceKey {
                resource_name: "other",
                ..key()
            },
            CollectionEvidenceKey {
                collection_id: "other",
                ..key()
            },
            CollectionEvidenceKey {
                caller: "did:key:other",
                ..key()
            },
            CollectionEvidenceKey {
                mode: "register",
                ..key()
            },
            CollectionEvidenceKey {
                expected_owner: Some("did:key:other"),
                ..key()
            },
            CollectionEvidenceKey {
                expected_owner: None,
                ..key()
            },
            CollectionEvidenceKey {
                provider_home: "home@address",
                ..key()
            },
        ];
        for other in changed {
            assert_ne!(base, other.request(None), "{other:?}");
        }
    }

    #[test]
    fn a_request_of_another_operation_is_not_observed() {
        let owner = PreparedInputRequest::new(
            PreparedInputKind::AcpDecision,
            br#"["did:key:caller","owner","policy","resource","doc",null]"#.to_vec(),
        );
        let fields: Vec<Value> = serde_json::from_slice(owner.exact_request()).unwrap();
        assert!(!is_collection_registration(&fields));
        let fields: Vec<Value> =
            serde_json::from_slice(key().request(None).exact_request()).unwrap();
        assert!(is_collection_registration(&fields));
    }
}
