//! What the multi-node actions share: the request context, errors, the
//! addresses of the nodes they name, and the heads of a document there.

use std::time::Duration;

use cid::Cid;
use storage::corekv::Key;
use storage::keys::doc_id_index::{DocIDToDocRefKey, DocRef};
use storage::keys::headstore::HeadstoreDocSetKey;
use storage::merge::head_set::Set;

use crate::scenario::Failure;
use crate::test_case::State;

/// How long Go's harness waits for a replicator's first push.
pub const REPLICATOR_COMPLETED: Duration = Duration::from_secs(1);
/// How long Go's harness waits for each local update event.
pub const UPDATE_EVENT: Duration = Duration::from_secs(1);
/// How long Go's harness waits for each merge event.
pub const MERGE_EVENT: Duration = Duration::from_secs(30);

pub fn failed<E>(error: E) -> Failure
where
    E: std::fmt::Display,
{
    Failure::operation(error.to_string())
}

/// Every P2P address of the nodes `targets` names, in order.
pub fn addresses_of(state: &State, targets: &[&str]) -> crate::Result<Vec<String>> {
    let mut addresses = Vec::new();
    for target in targets {
        addresses.extend(state.node(target)?.peer_info()?);
    }
    Ok(addresses)
}

/// A document's live heads on a node, each with its name and priority.
pub(crate) struct DocumentHeads(Vec<(String, Cid, u64)>);

impl DocumentHeads {
    /// The heads of `field`, or the composite's under `C`.
    pub(crate) fn of(&self, field: &str) -> Vec<(Cid, u64)> {
        self.0
            .iter()
            .filter(|(name, _, _)| name == field)
            .map(|(_, cid, priority)| (*cid, *priority))
            .collect()
    }
}

/// The live heads of the document `doc_id`, read from `node`'s own store.
pub(crate) fn document_heads(
    state: &State,
    node: &str,
    doc_id: &str,
) -> crate::Result<DocumentHeads> {
    let core = crate::actions::view_sync::core(state, node)?;
    Ok(state.block_on(async {
        let txn = core.database().new_txn(true).await.unwrap();
        let doc_ref = txn
            .systemstore()
            .unwrap()
            .get(&DocIDToDocRefKey::new(doc_id).bytes())
            .await
            .unwrap()
            .expect("the node holds the document");
        let doc_ref = DocRef::decode(&doc_ref).unwrap();
        let set = txn
            .headstore()
            .unwrap()
            .get(&HeadstoreDocSetKey::new(doc_ref.doc_short_id).bytes())
            .await
            .unwrap()
            .expect("the document has heads");
        let _ = txn.discard();
        let set = Set::read(&set).expect("a head set");
        let heads = set
            .live()
            .map(|(name, priority)| {
                let name = std::str::from_utf8(name).unwrap();
                let (field, cid) = name.rsplit_once('/').unwrap();
                (field.to_owned(), cid.parse().unwrap(), priority)
            })
            .collect();
        DocumentHeads(heads)
    }))
}
