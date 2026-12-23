//! The operations one request writes form a chain in the policy's log: each
//! names the operation the request wrote before it, the first the heads its
//! transaction read. A chained operation's parent is not signed yet when the
//! attempt asks for it, so the attempt asks for the whole operation
//! ([`PreparedInputKind::RelationshipOperation`]), naming its predecessor by
//! the predecessor's own request, and the wave that answers them signs them
//! in chain order, outside any transaction.
//!
//! An attempt keeps, per transaction, the request of the last operation it
//! wrote or asked for. The request of each operation is kept in the memo
//! under its object and that predecessor, so every attempt of a request
//! rebuilds the same requests and finds their answers: nothing is signed
//! twice. An attempt whose predecessor differs (a create the earlier attempt
//! made and this one does not) asks for another operation.

use std::sync::Arc;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::{Signature, SignatureHeader, SignatureType};
use defra_core::signing::RemoteSignatureInput;
use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use rapidhash::fast::RandomState;
use rapidhash::{HashMapExt, RapidHashMap};
use regolith::sync::{Atom, HopscotchMap, Lazy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::body::ActionBody;
use super::error::{RelationshipError, Result};
use super::intake::OperationBlocks;
use super::prepare::{unsigned, Prepared, Unsigned};
use super::store::{self, Stores};
use crate::access::signed::Signer;

/// Where an operation goes in the log.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum After {
    /// On these heads.
    Heads(Vec<Cid>),
    /// On the operation asked for under the request with this SHA-256.
    Operation(#[serde(with = "serde_bytes")] Vec<u8>),
}

/// What a request for one operation names.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Link {
    policy: String,
    author: String,
    action: ActionBody,
    after: After,
    /// The key that signs it, as a signature is asked of it, without data.
    #[serde(with = "serde_bytes")]
    signer: Vec<u8>,
}

fn malformed(reason: impl Into<String>) -> RelationshipError {
    RelationshipError::Chain(reason.into())
}

fn id(request: &PreparedInputRequest) -> Vec<u8> {
    Sha256::digest(request.exact_request()).to_vec()
}

/// The memo's note that its request asked for `request`.
fn asked(request: &PreparedInputRequest) -> PreparedInputRequest {
    let mut note = b"acp.relationship.asked\0".to_vec();
    note.extend_from_slice(&id(request));
    PreparedInputRequest::new(PreparedInputKind::Allocation, note)
}

/// How many transactions per policy keep their last operation: past that,
/// the oldest is forgotten and its next operation starts a chain of its own.
const KEPT: usize = 64;

#[derive(Clone)]
struct Entry {
    txn: u64,
    attested: bool,
    request: PreparedInputRequest,
}

type Slot = Arc<Atom<Vec<Entry>>>;

static LAST: Lazy<HopscotchMap<String, Slot, RandomState>> =
    Lazy::new(|| HopscotchMap::with_hasher(RandomState::default()));

fn slot(policy_id: &str) -> Slot {
    LAST.get_or_insert(policy_id.to_owned(), Arc::new(Atom::new(Vec::new())))
}

fn last(view: &NamespaceView, policy_id: &str, attested: bool) -> Option<PreparedInputRequest> {
    let txn = view.transaction_id();
    slot(policy_id).peek(|entries| {
        entries
            .iter()
            .find(|entry| entry.txn == txn && entry.attested == attested)
            .map(|entry| entry.request.clone())
    })
}

fn follow(view: &NamespaceView, policy_id: &str, attested: bool, request: PreparedInputRequest) {
    let txn = view.transaction_id();
    let entry = Entry {
        txn,
        attested,
        request,
    };
    slot(policy_id).rcu(|entries| {
        let mut kept = Vec::with_capacity(KEPT);
        kept.push(entry.clone());
        kept.extend(
            entries
                .iter()
                .filter(|held| !(held.txn == txn && held.attested == attested))
                .take(KEPT - 1)
                .cloned(),
        );
        kept
    });
}

/// The request under which the transaction of `stores` asks for the
/// operation `action` of `policy_id` by `author` about `object`, signed by
/// `signer`: after the last operation it asked for, or on the heads it reads
/// when it asked for none. It becomes the transaction's last.
#[allow(clippy::too_many_arguments)]
pub(super) async fn request(
    stores: &Stores,
    memo: &PreparedInputMemo,
    policy_id: &str,
    author: &str,
    object: &str,
    action: ActionBody,
    signer: &Signer,
    attested: bool,
) -> Result<PreparedInputRequest> {
    // Only an operation this request asked for is its predecessor: one an
    // earlier statement of the same transaction wrote is among the heads.
    let previous = last(&stores.systemstore, policy_id, attested)
        .filter(|previous| memo.get(&asked(previous)).is_some());
    let kept = PreparedInputRequest::new(
        PreparedInputKind::Allocation,
        format!(
            "acp.relationship.link\0{policy_id}\0{object}\0{}",
            previous
                .as_ref()
                .map(id)
                .map(hex::encode)
                .unwrap_or_default()
        )
        .into_bytes(),
    );
    let form = match memo.get(&kept) {
        Some(form) => form,
        None => {
            let after = match &previous {
                None => After::Heads(store::writing_heads(stores, policy_id, attested).await?),
                Some(previous) => match memo.get(previous) {
                    Some(answer) => After::Heads(vec![answered(&answer)?.0]),
                    None => After::Operation(id(previous)),
                },
            };
            let signer = signer
                .request(Vec::new())
                .encode()
                .map_err(|e| malformed(e.to_string()))?;
            let link = Link {
                policy: policy_id.to_owned(),
                author: author.to_owned(),
                action,
                after,
                signer,
            };
            let bytes = serde_ipld_dagcbor::to_vec(&link).map_err(|e| malformed(e.to_string()))?;
            memo.insert(kept, bytes)
        }
    };
    let request = PreparedInputRequest::new(PreparedInputKind::RelationshipOperation, form);
    memo.insert(asked(&request), Vec::new());
    follow(&stores.systemstore, policy_id, attested, request.clone());
    Ok(request)
}

/// The operation an answer holds, as `author` wrote it.
pub(super) fn prepared(answer: &[u8], author: &str) -> Result<Prepared> {
    let (cid, blocks) = answered(answer)?;
    Ok(Prepared {
        cid,
        author: author.to_owned(),
        blocks,
    })
}

/// An answer: the collection block's length, the block, then the document.
fn answered(answer: &[u8]) -> Result<(Cid, OperationBlocks)> {
    let (length, rest) = answer
        .split_first_chunk::<4>()
        .ok_or_else(|| malformed("an answer is too short"))?;
    let length = u32::from_be_bytes(*length) as usize;
    if rest.len() < length {
        return Err(malformed("an answer is too short"));
    }
    let (block, document) = rest.split_at(length);
    let cid =
        defra_core::block::generate_cid_from_bytes(block).map_err(|e| malformed(e.to_string()))?;
    Ok((
        cid,
        OperationBlocks {
            block: block.to_vec(),
            document: document.to_vec(),
        },
    ))
}

fn answer(blocks: &OperationBlocks) -> Result<Arc<[u8]>> {
    let length =
        u32::try_from(blocks.block.len()).map_err(|_| malformed("a block is too large"))?;
    let mut bytes = Vec::with_capacity(4 + blocks.block.len() + blocks.document.len());
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(&blocks.block);
    bytes.extend_from_slice(&blocks.document);
    Ok(Arc::from(bytes))
}

/// The operations of one wave, signed a step of the chain at a time.
pub(crate) struct Wave {
    links: Vec<Link>,
    signers: Vec<RemoteSignatureInput>,
    by_id: RapidHashMap<Vec<u8>, usize>,
    signed: Vec<Option<(Cid, Arc<[u8]>)>>,
}

/// An operation whose place is known, waiting for its two signatures.
pub(crate) struct Ready {
    index: usize,
    unsigned: Unsigned,
    requests: [PreparedInputRequest; 2],
}

impl Ready {
    /// The signatures it needs: its document's, then its block's.
    pub(crate) fn signature_requests(&self) -> &[PreparedInputRequest; 2] {
        &self.requests
    }
}

impl Wave {
    pub(crate) fn new(requests: &[&PreparedInputRequest]) -> Result<Self> {
        let mut links = Vec::with_capacity(requests.len());
        let mut signers = Vec::with_capacity(requests.len());
        let mut by_id = RapidHashMap::with_capacity(requests.len());
        for (index, request) in requests.iter().enumerate() {
            let link: Link = serde_ipld_dagcbor::from_slice(request.exact_request())
                .map_err(|e| malformed(e.to_string()))?;
            signers.push(
                RemoteSignatureInput::decode(&link.signer).map_err(|e| malformed(e.to_string()))?,
            );
            links.push(link);
            by_id.insert(id(request), index);
        }
        Ok(Self {
            signed: vec![None; links.len()],
            links,
            signers,
            by_id,
        })
    }

    /// The operations not signed yet whose place is known: on heads, or
    /// after one signed already. Empty once every one is signed.
    pub(crate) fn ready(&self) -> Result<Vec<Ready>> {
        let mut ready = Vec::new();
        let mut waiting = false;
        for (index, link) in self.links.iter().enumerate() {
            if self.signed[index].is_some() {
                continue;
            }
            let parents = match &link.after {
                After::Heads(heads) => heads.clone(),
                After::Operation(previous) => {
                    let previous = *self.by_id.get(previous).ok_or_else(|| {
                        malformed("it follows an operation its wave does not ask for")
                    })?;
                    match &self.signed[previous] {
                        Some((cid, _)) => vec![*cid],
                        None => {
                            waiting = true;
                            continue;
                        }
                    }
                }
            };
            let unsigned = unsigned(&link.policy, &link.author, link.action.clone(), parents)?;
            let (document, block) = unsigned.signed_bytes()?;
            let request = |data: Vec<u8>| -> Result<PreparedInputRequest> {
                let input = RemoteSignatureInput {
                    data,
                    ..self.signers[index].clone()
                };
                Ok(PreparedInputRequest::new(
                    PreparedInputKind::Signature,
                    input.encode().map_err(|e| malformed(e.to_string()))?,
                ))
            };
            ready.push(Ready {
                index,
                requests: [request(document)?, request(block)?],
                unsigned,
            });
        }
        if ready.is_empty() && waiting {
            return Err(malformed("its chain loops"));
        }
        Ok(ready)
    }

    /// `ready` with the signature values over its document and its block.
    pub(crate) fn sign(&mut self, ready: Ready, document: &[u8], block: &[u8]) -> Result<()> {
        let signer = &self.signers[ready.index];
        let signature = |value: &[u8]| {
            let kind: SignatureType = signer.key_type.into();
            Signature::new(
                SignatureHeader::new(kind, signer.public_key_hex.as_bytes().to_vec()),
                value.to_vec(),
            )
        };
        let prepared = ready
            .unsigned
            .with_signatures(signature(document), signature(block))?;
        self.signed[ready.index] = Some((prepared.cid, answer(&prepared.blocks)?));
        Ok(())
    }

    /// Every operation's answer, in the order the wave asked.
    pub(crate) fn answers(self) -> Result<Vec<Arc<[u8]>>> {
        self.signed
            .into_iter()
            .map(|signed| {
                signed
                    .map(|(_, answer)| answer)
                    .ok_or_else(|| malformed("an operation went unsigned"))
            })
            .collect()
    }
}
