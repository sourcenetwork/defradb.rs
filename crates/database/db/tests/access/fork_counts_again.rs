//! A fork the other way round: a block refused under the losing side that
//! counts once the winning side arrives. The owner makes key 2 an admin,
//! then, on one node, publishes a revision under which only the owner
//! writes and bumps `Users` to it; key 2 writes on the document pinning that
//! bump. Elsewhere the owner publishes another revision after the genesis,
//! as the genesis has it, with a lower CID: it wins, the bump has no effect,
//! and key 2 writes again in what its block pins. A node that kept the block
//! apart counts it and makes it a head, as one that knew the winner first.

use cid::Cid;
use db::access::exchange::PolicyBundle;
use db::access::relationships::ActionBody;
use defra_core::merge::MergeOutcome;
use serde_json::Value;

use super::documents::{admin, owned_document, peer, Peer};
use super::policy_store::signed_by;
use super::regrant::{merge, shown};
use super::relationships::{node, op, POLICY};

/// The genesis with `update` left to the owner alone.
fn owner_writes() -> String {
    POLICY.replace(
        "      - name: update\n        expr: admin\n",
        "      - name: update\n",
    )
}

async fn revision_cid(text: &str) -> Cid {
    let scratch = node().await;
    scratch
        .db
        .publish_dac_policy_revision_as(&signed_by(1), &scratch.policy, None, text)
        .await
        .unwrap()
        .cid
        .parse()
        .unwrap()
}

/// What every node is given: the losing side (the admin's grant, the
/// owner-only revision, its version and the bump), the winning revision
/// alone, and the bump the admin's block pins.
struct Sides {
    doc: String,
    first: Cid,
    losing: PolicyBundle,
    winning: PolicyBundle,
    bump: Cid,
}

async fn sides() -> Sides {
    let losing_text = owner_writes();
    assert_ne!(losing_text, POLICY, "update is left to the owner");
    let losing_cid = revision_cid(&losing_text).await;
    let mut winning_text = String::new();
    for variant in 0.. {
        let text = format!("{POLICY}# variant {variant}\n");
        if revision_cid(&text).await < losing_cid {
            winning_text = text;
            break;
        }
    }

    let losing = peer().await;
    let (first, c, doc) = owned_document(&losing).await;
    let node = &losing.node;
    let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
    node.db
        .receive_relationship_operations(&node.policy, vec![granted])
        .await
        .unwrap();
    node.db
        .publish_dac_policy_revision_as(&signed_by(1), &node.policy, None, &losing_text)
        .await
        .unwrap();
    let bump: Cid = node
        .db
        .bump_collection_as(&signed_by(1), "Users", None)
        .await
        .unwrap()
        .operation
        .parse()
        .unwrap();
    let held = node
        .db
        .relationship_operations_as(&defra_core::RequestContext::default(), &node.policy)
        .await
        .unwrap();
    assert!(held.iter().any(|info| info.cid == g.to_string()));
    let losing_bundle = node
        .db
        .policy_bundle(&node.policy, &[])
        .await
        .unwrap()
        .unwrap();

    let winning = peer().await;
    let info = winning
        .node
        .db
        .publish_dac_policy_revision_as(&signed_by(1), &winning.node.policy, None, &winning_text)
        .await
        .unwrap();
    let winning_cid: Cid = info.cid.parse().unwrap();
    let whole = winning
        .node
        .db
        .policy_bundle(&winning.node.policy, &[])
        .await
        .unwrap()
        .unwrap();
    let winning_bundle = PolicyBundle {
        policy_id: whole.policy_id.clone(),
        revisions: whole
            .revisions
            .iter()
            .filter(|bytes| {
                defra_core::block::generate_cid_from_bytes(bytes).unwrap() == winning_cid
            })
            .cloned()
            .collect(),
        ..PolicyBundle::default()
    };
    assert_eq!(winning_bundle.revisions.len(), 1);
    Sides {
        doc,
        first,
        losing: losing_bundle,
        winning: winning_bundle,
        bump,
    }
}

/// The admin's write on the first block, pinning the bump to the losing
/// side.
async fn admins_write(peer: &Peer, sides: &Sides) -> (Cid, Vec<u8>) {
    peer.block(2, "by the admin", 2, &[sides.first], Some(&[sides.bump]))
        .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    Losing,
    Winning,
    Write,
}

/// A fresh node holding the document, and what it shows once `arrivals`
/// came in that order, judging what is owed after each when `eager`.
async fn after(sides: &Sides, arrivals: &[Arrival], eager: bool) -> (Peer, Value) {
    let peer = peer().await;
    owned_document(&peer).await;
    for arrival in arrivals {
        match arrival {
            Arrival::Losing => {
                peer.handler
                    .take_in_policy_bundle(sides.losing.clone())
                    .await
                    .unwrap();
            }
            Arrival::Winning => {
                peer.handler
                    .take_in_policy_bundle(sides.winning.clone())
                    .await
                    .unwrap();
            }
            Arrival::Write => {
                let (write, bytes) = admins_write(&peer, sides).await;
                merge(&peer, &write, &bytes, &sides.doc, 2).await;
            }
        }
        if eager {
            peer.node.db.drain_document_judgements().await.unwrap();
        }
    }
    peer.node.db.drain_document_judgements().await.unwrap();
    let shown = shown(&peer, &sides.doc).await;
    (peer, shown)
}

/// A node kept the admin's write apart, refused under the side it knew;
/// once the winning revision arrives and its owed judgement runs, the write
/// counts, is the document's one head, and its text is read, its field's
/// head included. Every order of the three arrivals ends there.
#[test]
#[mantra_macros::req_test("defra.acp.documents.refused_kept")]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
fn a_write_refused_under_the_losing_side_counts_again_and_is_a_head_once_the_winner_arrives() {
    workers::block_on(async {
        use Arrival::*;
        let sides = sides().await;
        let peer = peer().await;
        owned_document(&peer).await;
        let node = &peer.node;
        peer.handler
            .take_in_policy_bundle(sides.losing.clone())
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();
        let (write, bytes) = admins_write(&peer, &sides).await;
        match peer.merge(&write, &bytes, &sides.doc, 2).await {
            MergeOutcome::Skipped {
                reason,
                terminal: true,
            } => assert!(reason.contains("it is kept apart"), "{reason}"),
            other => panic!("expected the write kept apart, got {other:?}"),
        }
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(
            peer.state(&sides.doc, &write).await.as_deref(),
            Some("refused")
        );
        assert_eq!(peer.heads(&sides.doc).await, vec![sides.first]);
        assert_eq!(peer.name(&sides.doc).await.as_deref(), Some("created"));

        peer.handler
            .take_in_policy_bundle(sides.winning.clone())
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(
            peer.state(&sides.doc, &write).await.as_deref(),
            Some("valid")
        );
        assert_eq!(peer.heads(&sides.doc).await, vec![write]);
        let field_heads = peer.field_heads(&sides.doc, "name").await;
        assert!(
            field_heads.contains(&peer.field_block(&write, "name").await),
            "the write's field block is a head of its field: {field_heads:?}"
        );
        assert_eq!(peer.name(&sides.doc).await.as_deref(), Some("by the admin"));
        let mine = shown(&peer, &sides.doc).await;

        let orders = [
            [Losing, Winning, Write],
            [Losing, Write, Winning],
            [Winning, Losing, Write],
            [Winning, Write, Losing],
            [Write, Losing, Winning],
            [Write, Winning, Losing],
        ];
        for order in orders {
            for eager in [false, true] {
                let (other, theirs) = after(&sides, &order, eager).await;
                assert_eq!(theirs, mine, "{order:?}, eager: {eager}");
                assert_eq!(
                    other.field_heads(&sides.doc, "name").await,
                    field_heads,
                    "{order:?}, eager: {eager}"
                );
            }
        }

        let next = node
            .db
            .finalize_document(&signed_by(1), "Users", &sides.doc)
            .await
            .unwrap();
        assert_eq!(
            peer.parents_of(&next).await,
            vec![write],
            "the owner builds on it"
        );
    })
    .unwrap()
}

/// A block kept apart that a peer sends again is skipped as already merged,
/// and still counts once the records change.
#[test]
#[mantra_macros::req_test("defra.acp.documents.refused_kept")]
fn a_kept_block_that_arrives_again_is_already_merged() {
    workers::block_on(async {
        let sides = sides().await;
        let (peer, _) = after(&sides, &[Arrival::Losing, Arrival::Write], true).await;
        let (write, bytes) = admins_write(&peer, &sides).await;
        assert_eq!(
            peer.state(&sides.doc, &write).await.as_deref(),
            Some("refused")
        );
        match peer.merge(&write, &bytes, &sides.doc, 2).await {
            MergeOutcome::Skipped {
                reason,
                terminal: true,
            } => assert_eq!(reason, MergeOutcome::ALREADY_MERGED),
            other => panic!("expected already merged, got {other:?}"),
        }
        peer.handler
            .take_in_policy_bundle(sides.winning.clone())
            .await
            .unwrap();
        peer.node.db.drain_document_judgements().await.unwrap();
        assert_eq!(
            peer.state(&sides.doc, &write).await.as_deref(),
            Some("valid")
        );
        assert_eq!(peer.heads(&sides.doc).await, vec![write]);
    })
    .unwrap()
}
