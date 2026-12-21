//! A fork in a policy, learnt in every order. The owner holds one key on two
//! nodes. Apart, one publishes a revision adding viewers, bumps `Users` to
//! it and makes key 4 a viewer; the other publishes a revision adding
//! editors, bumps `Users` to it and makes key 3 an editor, who then writes
//! the document. Both revisions follow the genesis, so the one with the
//! lower CID wins and the other side's bump, grant and write stop counting.
//! A node that takes the records in, in any order, ends as one that took
//! them in at once.

use cid::Cid;
use db::access::exchange::PolicyBundle;
use db::access::relationships::ActionBody;
use defra_core::merge::MergeOutcome;
use defra_core::RequestContext;
use serde_json::{json, Value};

use super::documents::{owned_document, peer, Peer};
use super::policy_store::signed_by;
use super::relationships::{node, op, reads, tuple};

const VIEWERS: &str = r#"
name: shared
resources:
  - name: doc
    relations:
      - name: reader
        types: [actor]
      - name: viewer
        types: [actor]
      - name: admin
        types: [actor]
        manages: [reader]
    permissions:
      - name: read
        expr: reader + admin + viewer
      - name: update
        expr: admin
      - name: delete
"#;

const EDITORS: &str = r#"
name: shared
resources:
  - name: doc
    relations:
      - name: reader
        types: [actor]
      - name: editor
        types: [actor]
      - name: admin
        types: [actor]
        manages: [reader]
    permissions:
      - name: read
        expr: reader + admin + editor
      - name: update
        expr: admin + editor
      - name: delete
"#;

/// What a node takes in after the document, in some order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    /// The viewers revision alone, as a registrar would hand it over.
    ViewersRevision,
    /// Everything the viewers side holds: its revisions, its versions, its
    /// bump and the viewer's grant.
    ViewersSide,
    EditorsRevision,
    EditorsSide,
    /// The editor's write.
    EditorsWrite,
}

const ALL: [Arrival; 5] = [
    Arrival::ViewersRevision,
    Arrival::ViewersSide,
    Arrival::EditorsRevision,
    Arrival::EditorsSide,
    Arrival::EditorsWrite,
];

/// The records of both sides, and which side wins.
struct Fork {
    policy: String,
    doc: String,
    first: Cid,
    viewers_revision: PolicyBundle,
    viewers_side: PolicyBundle,
    editors_revision: PolicyBundle,
    editors_side: PolicyBundle,
    editors_grant: Cid,
    editors_bump: Cid,
    editors_win: bool,
}

/// The owner's revision `text` of the policy, as published on a fresh node:
/// its CID depends only on what it follows, its text and its owner.
async fn revision_cid(text: &str) -> Cid {
    let scratch = node().await;
    let info = scratch
        .db
        .publish_dac_policy_revision_as(&signed_by(1), &scratch.policy, None, text)
        .await
        .unwrap();
    info.cid.parse().unwrap()
}

/// On `side`, holding the document, the owner publishes `text`, bumps
/// `Users` to it and grants `relation` to key `byte`; the bump and grant.
async fn publish_side(side: &Peer, doc: &str, text: &str, relation: &str, byte: u8) -> (Cid, Cid) {
    let node = &side.node;
    let owner = signed_by(1);
    node.db
        .publish_dac_policy_revision_as(&owner, &node.policy, None, text)
        .await
        .unwrap();
    let bump: Cid = node
        .db
        .bump_collection_as(&owner, "Users", None)
        .await
        .unwrap()
        .operation
        .parse()
        .unwrap();
    let (grant, granted) = op(
        node,
        1,
        ActionBody::Grant(tuple(doc, relation, byte)),
        &[bump],
    );
    let received = node
        .db
        .receive_relationship_operations(&node.policy, vec![granted])
        .await
        .unwrap();
    assert_eq!(received.stored, vec![grant], "{received:?}");
    (bump, grant)
}

/// The bundle of everything `side` holds, and the one carrying only its
/// revision `revision`.
async fn bundles(side: &Peer, revision: &Cid) -> (PolicyBundle, PolicyBundle) {
    let node = &side.node;
    let whole = node
        .db
        .policy_bundle(&node.policy, &[])
        .await
        .unwrap()
        .unwrap();
    let alone = PolicyBundle {
        policy_id: whole.policy_id.clone(),
        revisions: whole
            .revisions
            .iter()
            .filter(|bytes| defra_core::block::generate_cid_from_bytes(bytes).unwrap() == *revision)
            .cloned()
            .collect(),
        ..PolicyBundle::default()
    };
    assert_eq!(alone.revisions.len(), 1);
    (whole, alone)
}

/// The fork, with the editors' side winning when `editors_win`: the
/// viewers' text is varied by a comment until the CIDs fall that way.
async fn fork(editors_win: bool) -> Fork {
    let editors = revision_cid(EDITORS).await;
    let mut viewers_text = String::new();
    for variant in 0.. {
        let text = format!("{VIEWERS}# variant {variant}\n");
        if (editors < revision_cid(&text).await) == editors_win {
            viewers_text = text;
            break;
        }
    }
    let viewers = revision_cid(&viewers_text).await;

    let viewing = peer().await;
    let (first, _, doc) = owned_document(&viewing).await;
    let editing = peer().await;
    let (also_first, _, also_doc) = owned_document(&editing).await;
    assert_eq!((first, &doc), (also_first, &also_doc), "one document");

    publish_side(&viewing, &doc, &viewers_text, "viewer", 4).await;
    let (editors_bump, editors_grant) = publish_side(&editing, &doc, EDITORS, "editor", 3).await;
    let (viewers_side, viewers_revision) = bundles(&viewing, &viewers).await;
    let (editors_side, editors_revision) = bundles(&editing, &editors).await;
    Fork {
        policy: viewing.node.policy.clone(),
        doc,
        first,
        viewers_revision,
        viewers_side,
        editors_revision,
        editors_side,
        editors_grant,
        editors_bump,
        editors_win,
    }
}

/// Everything a node shows of the policy and the document.
async fn shown(peer: &Peer, fork: &Fork) -> Value {
    let node = &peer.node;
    let ambient = RequestContext::default();
    let chain = node.db.policy_chain(&fork.policy).await.unwrap().unwrap();
    let mut operations: Vec<Value> = node
        .db
        .relationship_operations_as(&ambient, &fork.policy)
        .await
        .unwrap()
        .into_iter()
        .map(|info| json!([info.cid, info.state, info.is_final]))
        .collect();
    operations.sort_by_key(|one| one.to_string());
    let lookup = node.db.policy_lookup(&fork.policy).await.unwrap().unwrap();
    let versions: Vec<String> = lookup.versions.keys().map(ToString::to_string).collect();
    let explained = node
        .db
        .explain_document(&fork.policy, &fork.doc)
        .await
        .unwrap();
    // A block refused under the revisions in force is not stored when it
    // arrives after the fork is known, and stays stored, refused, when it
    // arrived before: the design leaves that difference open.
    let mut blocks: Vec<Value> = explained
        .blocks
        .iter()
        .filter(|block| block.state != "refused")
        .map(|block| json!([block.cid, block.state, block.stamp]))
        .collect();
    blocks.sort_by_key(|one| one.to_string());
    let held: Vec<String> = peer
        .handler
        .held_back()
        .await
        .into_iter()
        .map(|held| held.cid)
        .collect();
    let mut readers = Vec::new();
    for byte in 1..=4 {
        readers.push(reads(node, byte, &fork.doc).await);
    }
    json!({
        "revisions": serde_json::to_value(chain.info()).unwrap(),
        "operations": operations,
        "versions in force": versions,
        "view": serde_json::to_value(
            node.db.relationship_view_as(&ambient, &fork.policy).await.unwrap()
        ).unwrap(),
        "readers": readers,
        "blocks": blocks,
        "held back": held,
        "text": peer.name(&fork.doc).await,
    })
}

/// What a fresh node shows once `arrivals` came in that order, judging what
/// is owed after each when `eager`, and in any case at the end.
async fn after(fork: &Fork, arrivals: &[Arrival], eager: bool) -> Value {
    let peer = peer().await;
    let (first, _, doc) = owned_document(&peer).await;
    assert_eq!((first, &doc), (fork.first, &fork.doc));
    let node = &peer.node;
    for arrival in arrivals {
        let bundle = match arrival {
            Arrival::ViewersRevision => Some(&fork.viewers_revision),
            Arrival::ViewersSide => Some(&fork.viewers_side),
            Arrival::EditorsRevision => Some(&fork.editors_revision),
            Arrival::EditorsSide => Some(&fork.editors_side),
            Arrival::EditorsWrite => None,
        };
        match bundle {
            Some(bundle) => {
                peer.handler
                    .take_in_policy_bundle(bundle.clone())
                    .await
                    .unwrap();
            }
            None => {
                let (cid, bytes) = peer
                    .block(
                        3,
                        "by the editor",
                        2,
                        &[fork.first],
                        Some(&[fork.editors_grant]),
                    )
                    .await;
                match peer.merge(&cid, &bytes, &fork.doc, 3).await {
                    MergeOutcome::Skipped { .. } | MergeOutcome::Rejected { .. } => {}
                    merged => assert!(merged.is_merged(), "{arrivals:?}: {merged:?}"),
                }
            }
        }
        if eager {
            node.db.drain_document_judgements().await.unwrap();
        }
    }
    node.db.drain_document_judgements().await.unwrap();
    shown(&peer, fork).await
}

fn permutations(items: &[Arrival]) -> Vec<Vec<Arrival>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut all = Vec::new();
    for (at, item) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(at);
        for mut tail in permutations(&rest) {
            tail.insert(0, *item);
            all.push(tail);
        }
    }
    all
}

/// The text the document reads, and who reads it, once everything is in:
/// the side that won decides.
fn expected_outcome(fork: &Fork, shown: &Value) {
    let (text, readers) = if fork.editors_win {
        (json!("by the editor"), json!([true, false, true, false]))
    } else {
        (json!("created"), json!([true, false, false, true]))
    };
    assert_eq!(shown["text"], text, "{shown:#}");
    assert_eq!(shown["readers"], readers, "{shown:#}");
    let forked: Vec<&Value> = shown["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|revision| revision["Forked"] == json!(true))
        .collect();
    assert_eq!(forked.len(), 2, "both sides are marked: {shown:#}");
    assert_eq!(shown["held back"], json!([]), "{shown:#}");
}

/// Every order of the five arrivals, judging owed work after each or only
/// at the end, with either side winning, shows what one node that took
/// everything in at once shows.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
fn every_arrival_order_of_a_fork_gives_one_state() {
    workers::block_on(async {
        for editors_win in [false, true] {
            let fork = fork(editors_win).await;
            let at_once = after(&fork, &ALL, false).await;
            expected_outcome(&fork, &at_once);
            for order in permutations(&ALL) {
                for eager in [false, true] {
                    let shown = after(&fork, &order, eager).await;
                    assert_eq!(
                        shown, at_once,
                        "editors win: {editors_win}, {order:?}, eager: {eager}"
                    );
                }
            }
        }
    })
    .unwrap()
}

/// A node that counted the losing side's bump, grant and write learns the
/// winning revision afterwards: the bump has no effect, the editor's grant
/// and write stop counting, and the editor no longer reads.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
fn the_winning_side_arriving_after_a_bump_to_the_losing_side_undoes_the_bump() {
    workers::block_on(async {
        use Arrival::*;
        let fork = fork(false).await;
        let peer = peer().await;
        owned_document(&peer).await;
        let node = &peer.node;
        peer.handler
            .take_in_policy_bundle(fork.editors_side.clone())
            .await
            .unwrap();
        let (cid, bytes) = peer
            .block(
                3,
                "by the editor",
                2,
                &[fork.first],
                Some(&[fork.editors_grant]),
            )
            .await;
        assert!(peer.merge(&cid, &bytes, &fork.doc, 3).await.is_merged());
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(peer.name(&fork.doc).await.as_deref(), Some("by the editor"));
        assert!(reads(node, 3, &fork.doc).await);

        let received = peer
            .handler
            .take_in_policy_bundle(fork.viewers_revision.clone())
            .await
            .unwrap();
        assert_eq!(received.revisions_stored.len(), 1, "{received:?}");
        assert_eq!(
            node.db.documents_owed_judgement("Users").await.unwrap(),
            1,
            "the document is owed a judgement"
        );
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(peer.name(&fork.doc).await.as_deref(), Some("created"));
        assert!(
            !reads(node, 3, &fork.doc).await,
            "the editor's grant is void"
        );
        let ambient = RequestContext::default();
        let operations = node
            .db
            .relationship_operations_as(&ambient, &fork.policy)
            .await
            .unwrap();
        let state = |cid: &Cid| {
            operations
                .iter()
                .find(|info| info.cid == cid.to_string())
                .map(|info| info.state)
        };
        assert_eq!(
            state(&fork.editors_bump),
            Some(acp::OperationState::Valid),
            "the owner's bump stands, with no effect"
        );
        assert_ne!(state(&fork.editors_grant), Some(acp::OperationState::Valid));
        assert_eq!(
            after(&fork, &[EditorsSide, EditorsWrite, ViewersRevision], true).await,
            shown(&peer, &fork).await
        );
    })
    .unwrap()
}

/// A version on the losing revision is stored by a node that already knows
/// the fork, as by one that took it in first; it is never in force, and
/// the bump naming it is taken in and stops waiting.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
#[mantra_macros::req_test("defra.acp.exchange.records")]
fn a_version_on_the_losing_side_is_kept_and_not_in_force() {
    workers::block_on(async {
        let fork = fork(false).await;
        let peer = peer().await;
        owned_document(&peer).await;
        let node = &peer.node;
        peer.handler
            .take_in_policy_bundle(fork.viewers_side.clone())
            .await
            .unwrap();
        let received = peer
            .handler
            .take_in_policy_bundle(fork.editors_side.clone())
            .await
            .unwrap();
        assert!(received.rejected.is_empty(), "{received:?}");
        assert_eq!(received.versions_stored.len(), 1, "{received:?}");
        assert!(
            received.operations_stored.contains(&fork.editors_bump),
            "the bump does not wait: {received:?}"
        );
        let lookup = node.db.policy_lookup(&fork.policy).await.unwrap().unwrap();
        assert_eq!(lookup.records.len(), 3, "every version is kept");
        assert_eq!(
            lookup.versions.len(),
            2,
            "the first version and the viewers' are in force"
        );
        assert!(!lookup.versions.contains_key(&received.versions_stored[0]));
    })
    .unwrap()
}

/// The owner publishes, on a node that counted the editors' bump, a
/// revision following the genesis with a lower CID: the node judges the
/// log and the document again as when the revision arrives from a peer.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
fn a_local_revision_that_wins_a_fork_undoes_the_bump_to_the_other_side() {
    workers::block_on(async {
        let fork = fork(false).await;
        let peer = peer().await;
        owned_document(&peer).await;
        let node = &peer.node;
        peer.handler
            .take_in_policy_bundle(fork.editors_side.clone())
            .await
            .unwrap();
        assert!(reads(node, 3, &fork.doc).await);
        let viewers = fork.viewers_revision.revisions[0].clone();
        let revision = db::access::dac::revision::PolicyRevision::decode(&viewers).unwrap();
        let genesis = node
            .db
            .policy_chain(&fork.policy)
            .await
            .unwrap()
            .unwrap()
            .genesis;
        node.db
            .publish_dac_policy_revision_as(
                &signed_by(1),
                &fork.policy,
                Some(&genesis.to_string()),
                &revision.body.definition,
            )
            .await
            .unwrap();
        assert!(
            !reads(node, 3, &fork.doc).await,
            "the editors' bump is undone"
        );
        assert_eq!(
            node.db.documents_owed_judgement("Users").await.unwrap(),
            1,
            "the document is owed a judgement"
        );
    })
    .unwrap()
}
