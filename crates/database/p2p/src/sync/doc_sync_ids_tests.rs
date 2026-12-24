use async_trait::async_trait;
use cid::Cid;

use super::*;
use crate::error::{Error, Result};

/// "book" has five chunks, "broken" fails its lookup, and the rest have none.
/// Counts the follower lookups it answers.
#[derive(Default)]
struct Followers {
    lookups: std::sync::atomic::AtomicUsize,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentHeadProvider for Followers {
    async fn get_document_heads(&self, _doc_id: &str) -> Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    async fn get_collection_heads(&self, _collection_id: &str) -> Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    async fn following_doc_ids(&self, doc_id: &str) -> Result<Vec<String>> {
        self.lookups
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        match doc_id {
            "book" => Ok((0..5).map(|i| format!("chunk{i}")).collect()),
            "broken" => Err(Error::HeadProvider("lookup failed".into())),
            _ => Ok(Vec::new()),
        }
    }
}

fn ids(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn refusal(result: std::result::Result<Vec<String>, FollowerError>) -> String {
    match result {
        Err(FollowerError::TooMany(refusal)) => refusal.to_string(),
        other => panic!("the request must be refused, got {other:?}"),
    }
}

#[nuclei::test]
async fn followers_come_after_the_requested_ids() {
    let requested = ids(&["book", "plain"]);
    let all = with_followers(&Followers::default(), &requested, 7)
        .await
        .unwrap();
    let mut expected = requested.clone();
    expected.extend((0..5).map(|i| format!("chunk{i}")));
    assert_eq!(all, expected);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.chunk.cutter.hash")]
async fn a_failed_follower_lookup_fails_the_request() {
    let requested = ids(&["broken", "book"]);
    let error = with_followers(&Followers::default(), &requested, 7)
        .await
        .expect_err("a follower lookup failure must fail the request");
    assert_eq!(
        error.to_string(),
        "head provider error: lookup failed",
        "the lookup error must be preserved"
    );
    assert!(matches!(
        error,
        FollowerError::Lookup(Error::HeadProvider(message)) if message == "lookup failed"
    ));
}

#[nuclei::test]
async fn more_requested_ids_than_the_limit_are_refused_before_any_lookup() {
    let provider = Followers::default();
    let message = refusal(with_followers(&provider, &ids(&["a", "b", "c"]), 2).await);
    assert_eq!(
        message,
        "DocSyncRequest contains 3 doc IDs, exceeding the limit of 2"
    );
    assert_eq!(
        provider.lookups.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[nuclei::test]
async fn a_request_at_the_limit_is_refused_when_its_chunks_pass_it() {
    let provider = Followers::default();
    let requested = ids(&["book", "plain", "other"]);
    let message = refusal(with_followers(&provider, &requested, 3).await);
    assert_eq!(
        message,
        "DocSyncRequest with its documents' chunks exceeds the limit of 3 doc IDs"
    );
    // The first parent already passes the limit, so the others are never looked up.
    assert_eq!(
        provider.lookups.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

#[nuclei::test]
async fn chunks_that_fit_the_limit_are_served() {
    let all = with_followers(&Followers::default(), &ids(&["book"]), 6)
        .await
        .unwrap();
    assert_eq!(all.len(), 6);
}

#[nuclei::test]
async fn an_id_listed_twice_or_among_the_chunks_counts_once() {
    let requested = ids(&["book", "book", "chunk1", "chunk3"]);
    let all = with_followers(&Followers::default(), &requested, 6)
        .await
        .unwrap();
    let mut expected = ids(&["book", "chunk1", "chunk3"]);
    expected.extend(["chunk0", "chunk2", "chunk4"].map(str::to_string));
    assert_eq!(all, expected);
}

#[nuclei::test]
async fn the_refusal_reports_the_count_that_went_over() {
    let refused = with_followers(&Followers::default(), &ids(&["book"]), 3)
        .await
        .unwrap_err();
    let FollowerError::TooMany(refused) = refused else {
        panic!("expected a limit refusal, got {refused:?}");
    };
    assert_eq!(refused, TooMany::WithChunks { count: 6, max: 3 });
    assert_eq!(refused.count(), 6);
}

#[nuclei::test]
async fn the_first_page_carries_every_requested_document() {
    let requested = vec!["zbook".to_string(), "abook".to_string()];
    let page = page_with_followers(&Followers::default(), &requested, false, None, 2)
        .await
        .unwrap();
    assert_eq!(page.doc_ids, requested);
    assert!(page.next_followers_only);
}

#[nuclei::test]
async fn a_parent_with_many_followers_pages_until_every_document_arrives_once() {
    let requested = vec!["book".to_string()];
    let mut seen = Vec::new();
    let mut start_after = None;
    let mut followers_only = false;
    loop {
        let page = page_with_followers(
            &Followers::default(),
            &requested,
            followers_only,
            start_after.as_deref(),
            2,
        )
        .await
        .unwrap();
        seen.extend(page.doc_ids);
        if page.next_followers_only {
            followers_only = true;
            start_after = None;
            continue;
        }
        match page.next_after {
            Some(next) => start_after = Some(next),
            None => break,
        }
    }
    seen.sort_unstable();
    let mut expected: Vec<_> = std::iter::once("book".to_string())
        .chain((0..5).map(|i| format!("chunk{i}")))
        .collect();
    expected.sort_unstable();
    assert_eq!(seen, expected);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.chunk.cutter.hash")]
async fn a_failed_follower_lookup_fails_a_follower_page() {
    let error = page_with_followers(
        &Followers::default(),
        &ids(&["broken", "book"]),
        true,
        None,
        2,
    )
    .await
    .expect_err("a follower page must not omit a document whose followers failed");
    assert_eq!(error.to_string(), "head provider error: lookup failed");
}
