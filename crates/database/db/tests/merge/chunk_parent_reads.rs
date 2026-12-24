//! A chunk of a parent without a policy shows to every reader. Under a
//! policy, and through the parent's app validator: `read::chunk_visibility`.

use super::chunk_surfaces::{add_article, chunks, commits, readers};
use super::chunk_update_journal::{merge_chunk, node_with_policy, BODY};

#[test]
fn a_chunk_of_a_parent_without_a_policy_shows_to_every_reader() {
    workers::block_on(async {
        let author = node_with_policy(false).await;
        let peer = node_with_policy(false).await;
        let parent = add_article(&peer).await;
        let (chunk_id, _) = merge_chunk(&author, &peer, &parent, BODY, None).await;

        for reader in readers() {
            assert_eq!(
                chunks(&peer, reader.clone()).await,
                std::slice::from_ref(&chunk_id)
            );
            assert!(commits(&peer, &chunk_id, reader).await > 0);
        }
    })
    .unwrap()
}
