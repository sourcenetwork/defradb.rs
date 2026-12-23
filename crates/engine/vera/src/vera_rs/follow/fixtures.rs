//! Signed requests and a deployment for the term tests.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alloy_primitives::{Bytes, B256};
use base64::Engine as _;
use defra_core::thread_bounds::MaybeBoxFuture;
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use vera_domain::NativeTx;

use super::{Chain, Confirmation, Replay, Replayed};
use crate::provider::ProviderError;
use crate::vera_rs::abi::IAcp;
use crate::vera_rs::{abi::ACP_ADDRESS, policy_cmd};
use crate::{PolicyAction, PolicyCommand, PolicySubject, SubjectRef};
use alloy_sol_types::SolCall as _;

pub(super) const POLICY: &str = "1111111111111111111111111111111111111111111111111111111111111111";
/// A policy no request of the tests is on.
pub(super) const OTHER_POLICY: &str =
    "2222222222222222222222222222222222222222222222222222222222222222";
pub(super) const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
pub(super) const READER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

/// A delegation issued by `actor`, as far as the term check reads one.
pub(super) fn token(actor: &str) -> String {
    signed_claims(serde_json::json!({ "iss": actor }))
}

/// A delegation issued by `actor` that expires at `exp`.
pub(super) fn token_until(actor: &str, exp: u64) -> String {
    signed_claims(serde_json::json!({ "iss": actor, "exp": exp }))
}

fn signed_claims(claims: serde_json::Value) -> String {
    let encode = |value: serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
    };
    format!(
        "{}.{}.signature",
        encode(serde_json::json!({ "typ": "vera-delegation-v1+jwt" })),
        encode(claims)
    )
}

/// The request with `sequence` that sends `action` on `object`.
pub(super) fn wire(sequence: u64, object: &str, action: PolicyAction<'_>) -> Vec<u8> {
    wire_under(sequence, object, action, &token(OWNER))
}

/// [`wire`], sent under the delegation `token`.
pub(super) fn wire_under(
    sequence: u64,
    object: &str,
    action: PolicyAction<'_>,
    token: &str,
) -> Vec<u8> {
    wire_in(sequence, POLICY, object, action, token)
}

/// [`wire_under`], on `policy`.
pub(super) fn wire_in(
    sequence: u64,
    policy: &str,
    object: &str,
    action: PolicyAction<'_>,
    token: &str,
) -> Vec<u8> {
    let command = PolicyCommand {
        policy_id: policy,
        resource: "users",
        object_id: object,
        action,
    };
    let typed = policy_cmd::typed(&command).expect("command");
    let calldata = policy_cmd::calldata(token, policy, &typed).expect("calldata");
    sign(sequence, calldata)
}

/// The call that archives `object`, as a batch member.
pub(super) fn archive_calldata(object: &str) -> Vec<u8> {
    let calldata = policy_cmd::calldata(
        &token(OWNER),
        POLICY,
        &policy_cmd::archive_object("users", object),
    )
    .expect("calldata");
    calldata.into()
}

/// The request with `sequence` that archives `object`.
pub(super) fn archive(sequence: u64, object: &str) -> Vec<u8> {
    sign(sequence, archive_calldata(object).into())
}

/// The `bearerPolicyCmds` request that registers each of `objects`, in
/// order, as `register_objects` sends it.
pub(super) fn listed(sequence: u64, objects: &[&str]) -> Vec<u8> {
    let commands = objects
        .iter()
        .map(|object| {
            let typed = policy_cmd::typed(&PolicyCommand {
                policy_id: POLICY,
                resource: "users",
                object_id: object,
                action: register(),
            })
            .expect("command");
            (POLICY.to_owned(), typed)
        })
        .collect();
    let calldata = vera_client::PolicyOperation::list(commands)
        .and_then(|operation| operation.calldata(&token(OWNER)))
        .expect("calldata");
    sign(sequence, calldata.into())
}

/// The `batchCalls` request carrying the already-encoded calls, in order.
pub(super) fn batch(sequence: u64, calls: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let calls = calls.into_iter().map(Bytes::from).collect::<Vec<Bytes>>();
    let calldata = IAcp::batchCallsCall { calls }.abi_encode().into();
    sign(sequence, calldata)
}

fn sign(sequence: u64, calldata: alloy_primitives::Bytes) -> Vec<u8> {
    vera_client::BlsSigner::from_le_bytes_mod_order([7u8; 32], 9001)
        .expect("signer")
        .sign_native_tx_with_sequence(ACP_ADDRESS, calldata, sequence)
        .expect("signed")
}

pub(super) fn register() -> PolicyAction<'static> {
    PolicyAction::RegisterObject
}

pub(super) fn grant(subject: &SubjectRef) -> PolicyAction<'_> {
    PolicyAction::SetRelationship {
        relation: "reader",
        subject: PolicySubject::Actor(subject),
    }
}

pub(super) fn revoke(subject: &SubjectRef) -> PolicyAction<'_> {
    PolicyAction::DeleteRelationship {
        relation: "reader",
        subject: PolicySubject::Actor(subject),
    }
}

/// The confirmation of `wire`, at `height`.
pub(super) fn confirmed(wire: Vec<u8>, height: u64) -> Confirmation {
    let tx = NativeTx::decode_wire(&wire).expect("wire");
    Confirmation {
        sequence: tx.nonce,
        submission: tx.tx_id().0,
        height,
        success: None,
        wire,
    }
}

/// A deployment after a switch: the submissions it holds, how it answers a
/// replay of each one, and what it was sent.
#[derive(Default)]
pub(super) struct Deployment {
    held: HopscotchMap<B256, (), RandomState>,
    refuses: HopscotchMap<B256, (), RandomState>,
    /// A replay after this many fails, as an unreachable node does.
    pub unreachable_after: Option<usize>,
    /// The replay of this index is executed, and its answer is lost.
    pub answer_lost_at: Option<usize>,
    replays: AtomicUsize,
    pub sent: kovan_queue::seg_queue::SegQueue<u64>,
    /// The node is a backup: it takes no replay, and nothing relays one.
    pub standby: AtomicBool,
    /// The time of the block every replay is confirmed in.
    pub time: u64,
    /// The policies whose permissions subtract.
    subtracting: Vec<String>,
}

impl Deployment {
    pub(super) fn holding<'a>(held: impl IntoIterator<Item = &'a Confirmation>) -> Self {
        let deployment = Self::default();
        for confirmation in held {
            deployment.held.insert(confirmation.submission, ());
        }
        deployment
    }

    /// Every replay is confirmed in a block of time `time`.
    pub(super) fn at(mut self, time: u64) -> Self {
        self.time = time;
        self
    }

    /// A permission of `policy` subtracts a relation.
    pub(super) fn subtracting(mut self, policy: &str) -> Self {
        self.subtracting.push(policy.to_owned());
        self
    }

    /// A replay of `confirmation` is refused.
    pub(super) fn refuse(self, confirmation: &Confirmation) -> Self {
        self.refuses.insert(confirmation.submission, ());
        self
    }

    /// The sequences sent again, in order.
    pub(super) fn replayed(&self) -> Vec<u64> {
        std::iter::from_fn(|| self.sent.pop()).collect()
    }
}

impl Chain for Deployment {
    fn holds(&self, submission: B256) -> MaybeBoxFuture<'_, Result<bool, ProviderError>> {
        Box::pin(async move { Ok(self.held.get(&submission).is_some()) })
    }

    fn replay<'a>(&'a self, wire: &'a [u8]) -> MaybeBoxFuture<'a, Result<Replay, ProviderError>> {
        Box::pin(async move {
            if self.standby.load(Ordering::Relaxed) {
                return Ok(Replay::Standby);
            }
            let done = self.replays.fetch_add(1, Ordering::Relaxed);
            if self.unreachable_after.is_some_and(|limit| done >= limit) {
                return Err(ProviderError::Unavailable("no route".into()));
            }
            let tx = NativeTx::decode_wire(wire).expect("wire");
            let submission = tx.tx_id().0;
            self.sent.push(tx.nonce);
            self.held.insert(submission, ());
            if self.answer_lost_at == Some(done) {
                return Err(ProviderError::Unavailable("connection reset".into()));
            }
            Ok(Replay::Answered(Replayed {
                executed: self.refuses.get(&submission).is_none(),
                exists: false,
                height: 100 + tx.nonce,
                time: self.time,
            }))
        })
    }

    fn subtracts<'a>(&'a self, policy: &'a str) -> MaybeBoxFuture<'a, bool> {
        Box::pin(async move { self.subtracting.iter().any(|candidate| candidate == policy) })
    }
}

/// The journal's entries, by sequence.
pub(super) fn entries(journal: &super::Journal) -> BTreeMap<u64, Confirmation> {
    journal
        .sequences()
        .map(|sequence| (sequence, journal.entry(sequence).expect("entry")))
        .collect()
}
