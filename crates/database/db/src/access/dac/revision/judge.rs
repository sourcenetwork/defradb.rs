//! Whether a policy revision signed elsewhere may be stored: the one check a
//! node makes of a revision a peer sends and of one a client submits, so a
//! signed revision a node takes from its client is one its peers take too.

use cid::Cid;

use super::{policy_id, PolicyChain, PolicyRevision};

/// A record's CID and why it is refused.
pub type Rejection = (String, String);

/// What becomes of a received revision.
pub enum Judged {
    Taken,
    /// What it follows is not held yet.
    Waits,
    Refused(String),
}

/// `bytes` read as a policy revision, with its CID.
pub fn decode_revision(bytes: &[u8]) -> Result<(PolicyRevision, Cid), Rejection> {
    let cid = defra_core::block::generate_cid_from_bytes(bytes).map_err(|e| {
        (
            "<undecodable>".to_owned(),
            format!("a policy revision is refused: {e}"),
        )
    })?;
    let revision = PolicyRevision::decode(bytes).map_err(|e| {
        (
            cid.to_string(),
            format!("policy revision {cid} is refused: {e}"),
        )
    })?;
    Ok((revision, cid))
}

/// Why a record signed by `signer` that names `owner` is refused, if it is:
/// only the owner signs its records; a node signing for a caller attests,
/// and peers do not take attestations.
pub fn attested(kind: &str, cid: &Cid, owner: &str, signer: &str) -> Option<String> {
    (owner != signer).then(|| {
        format!(
            "{kind} {cid} is refused: it names {owner} as its owner but is signed by {signer}, and a peer takes only records their owner signed"
        )
    })
}

/// Why the revision `cid` is refused when its signature does not verify or
/// its signer is not the owner it names.
pub fn signed_by_owner(cid: &Cid, revision: &PolicyRevision) -> Result<(), String> {
    let signer = revision
        .signer()
        .map_err(|e| format!("policy revision {cid} is refused: {e}"))?;
    match attested("policy revision", cid, &revision.body.owner, &signer) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// Whether the revision `cid` of `policy` can be stored on top of `chain`,
/// once its signature is known to be its owner's.
pub fn judge_revision(
    policy: &str,
    cid: &Cid,
    revision: &PolicyRevision,
    chain: Option<&PolicyChain>,
) -> Judged {
    let refused =
        |reason: String| Judged::Refused(format!("policy revision {cid} is refused: {reason}"));
    if !revision.body.is_well_formed() {
        return refused("it is neither a genesis nor a revision following one".to_owned());
    }
    let parsed = match crate::access::dac::parse(&revision.body.definition) {
        Ok(parsed) => parsed,
        Err(e) => return refused(e),
    };
    match (revision.body.follows, &revision.body.nonce) {
        (None, Some(nonce)) => {
            if policy_id(cid, nonce) != policy {
                return refused(format!("it is the genesis of another policy than {policy}"));
            }
            match acp::policy_text::check_revision(&[], &parsed) {
                Ok(()) => Judged::Taken,
                Err(e) => refused(e.to_string()),
            }
        }
        (Some(follows), _) => {
            if revision.body.policy.as_deref() != Some(policy) {
                return refused(format!("it does not name policy {policy}"));
            }
            let Some(chain) = chain else {
                return Judged::Waits;
            };
            if revision.body.owner != chain.owner() {
                return refused(format!(
                    "it is signed by {}, but the owner of policy {policy} is {}",
                    revision.body.owner,
                    chain.owner()
                ));
            }
            let Some(history) = chain.history(&follows) else {
                return Judged::Waits;
            };
            let earlier: Result<Vec<_>, String> = history
                .iter()
                .map(|held| crate::access::dac::parse(&held.body.definition))
                .collect();
            let earlier = match earlier {
                Ok(earlier) => earlier,
                Err(e) => return refused(format!("an earlier revision does not parse: {e}")),
            };
            let earlier: Vec<_> = earlier.iter().collect();
            match acp::policy_text::check_revision(&earlier, &parsed) {
                Ok(()) => Judged::Taken,
                Err(e) => refused(e.to_string()),
            }
        }
        (None, None) => refused("it is neither a genesis nor a revision following one".to_owned()),
    }
}
