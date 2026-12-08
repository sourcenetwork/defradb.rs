//! How a page is filled: what the search reads, when it widens, gives up and
//! falls back, and what it reports.

use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::Context;

use serde_json::json;

use super::library::{chunk, Library, Stored, CHUNKS, PARENTS};
use super::{answer, passages, run, short_ids, Validator};

/// The stored fields of a chunk with a vector.
const FIELDS: u64 = 4;
/// The most chunks a search may ask for, for each row of the page.
const BUDGET: usize = 4096;

/// `n` chunks of article `parent`, each nearer than the next, from `nearest` down.
fn shelf(parent: usize, n: usize, nearest: f64) -> Vec<Stored> {
    (0..n)
        .map(|i| chunk(parent, i, [nearest - i as f64, 0.0]))
        .collect()
}

/// Refuses every chunk of article 0.
fn refuse_article_0() -> Option<Arc<Validator>> {
    Some(Validator::refusing(PARENTS, vec![Library::parent_id(0)]))
}

#[test]
fn a_page_reads_only_the_chunks_the_index_returned() {
    let library = Arc::new(Library::new(shelf(0, 100, 1_000.0)));
    let found = answer(&library, None, &passages(", limit: 3"));
    assert_eq!(short_ids(&found), vec![0, 1, 2]);
    assert_eq!(found.rows[0].1, Some(1_000.0));
    assert_eq!(found.reasons, Vec::<String>::new());
    assert_eq!(
        found.scan,
        json!({
            "iterations": 4,
            "docFetches": 3,
            "fieldFetches": 3 * FIELDS,
            "indexFetches": 1,
            "vectorIndex": "Article__body_chunk_body_v_ASC",
        })
    );
    assert!(!library.every_chunk_read.load(Ordering::Relaxed));
}

#[test]
fn the_search_widens_past_refused_chunks() {
    let mut chunks = shelf(0, 10, 1_000.0);
    chunks.extend(shelf(1, 5, 500.0));
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, refuse_article_0(), &passages(", limit: 2"));
    assert_eq!(short_ids(&found), vec![10, 11]);
    // 2, 4, 8 and 16 chunks: the last search reaches article 1.
    assert_eq!(library.searches.load(Ordering::Relaxed), 4);
    assert_eq!(library.widest.load(Ordering::Relaxed), 16);
    assert!(!library.every_chunk_read.load(Ordering::Relaxed));
}

#[test]
fn a_widened_search_never_reads_a_chunk_again() {
    let mut chunks = shelf(0, 30, 1_000.0);
    chunks.iter_mut().for_each(|chunk| chunk.listed = false);
    chunks.extend(shelf(1, 5, 500.0));
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, None, &passages(", limit: 1"));
    assert_eq!(short_ids(&found), vec![30]);
    assert_eq!(library.widest.load(Ordering::Relaxed), 32);
    assert_eq!(found.scan["docFetches"], json!(32));
    assert_eq!(found.scan["indexFetches"], json!(6));
}

#[test]
fn nearer_chunks_a_wider_search_finds_take_the_place_of_those_found_before() {
    // The first search finds a refused chunk and the farthest one.
    let mut chunks = vec![chunk(0, 0, [10.0, 0.0])];
    chunks.extend(shelf(1, 4, 9.0));
    let mut library = Library::new(chunks);
    library.late = ([1, 2, 3].into_iter().collect(), 4);
    let library = Arc::new(library);
    let found = answer(&library, refuse_article_0(), &passages(", limit: 2"));
    assert_eq!(short_ids(&found), vec![1, 2]);
    assert!(!library.every_chunk_read.load(Ordering::Relaxed));
}

#[test]
fn every_chunk_a_wider_search_returns_competes_for_the_page() {
    let mut chunks = shelf(0, 3, 10_000.0);
    chunks.iter_mut().for_each(|chunk| chunk.listed = false);
    chunks.extend(shelf(1, 200, 5_000.0));
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, None, &passages(", limit: 100"));
    assert_eq!(found.rows.len(), 100);
    // The second search returns 100 new chunks, and each may be nearer than those before.
    assert_eq!(found.scan["docFetches"], json!(200));
    assert_eq!(found.scan["iterations"], json!(101));
    assert_eq!(found.scan["indexFetches"], json!(2));
}

#[test]
fn the_search_stops_at_its_budget_and_every_chunk_is_checked() {
    let mut chunks: Vec<Stored> = (0..=BUDGET)
        .map(|_| Stored {
            listed: false,
            ..chunk(0, 0, [2.0, 0.0])
        })
        .collect();
    chunks.push(chunk(1, 0, [1.0, 0.0]));
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, None, &passages(", limit: 1"));
    assert_eq!(short_ids(&found), vec![BUDGET + 1]);
    assert_eq!(library.widest.load(Ordering::Relaxed), BUDGET);
    assert_eq!(found.scan["fallback"], json!("budget"));
}

#[test]
fn an_index_that_runs_out_falls_back_to_every_chunk() {
    let mut chunks = shelf(0, 2, 10.0);
    chunks.push(Stored {
        vector: None,
        ..chunk(0, 2, [0.0, 0.0])
    });
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, None, &passages(", limit: 3"));
    assert_eq!(short_ids(&found), vec![0, 1, 2]);
    assert_eq!(found.rows[2].1, None);
    assert_eq!(
        found.scan,
        json!({
            "iterations": 4,
            "docFetches": 5,
            "fieldFetches": 5 * FIELDS,
            "indexFetches": 1,
            "vectorIndex": "Article__body_chunk_body_v_ASC",
            "fallback": "ranOut",
        })
    );
}

#[test]
fn a_graph_only_index_that_runs_out_keeps_the_passages_it_found() {
    let mut chunks = shelf(0, 1, 10.0);
    chunks.push(Stored {
        vector: None,
        ..chunk(0, 1, [0.0, 0.0])
    });
    let mut library = Library::new(chunks);
    library.left_out_pending = true;
    let library = Arc::new(library);
    let query =
        passages(", limit: 2").replace("vector: [1, 0]", "vector: [1, 0], includePending: false");
    let found = answer(&library, None, &query);
    assert_eq!(short_ids(&found), vec![0]);
    assert_eq!(found.rows.len(), 1);
    assert!(!library.every_chunk_read.load(Ordering::Relaxed));
    assert!(found.scan.get("fallback").is_none());
}

#[test]
fn an_index_that_returns_nothing_new_falls_back_to_every_chunk() {
    let mut chunks = shelf(0, 2, 10.0);
    chunks[1].listed = false;
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, None, &passages(", limit: 2"));
    assert_eq!(short_ids(&found), vec![0]);
    assert_eq!(found.scan["fallback"], json!("nothingNew"));
    assert_eq!(found.scan["indexFetches"], json!(2));
}

#[test]
fn a_page_the_index_fills_leaves_out_a_chunk_without_a_vector() {
    let mut chunks = vec![Stored {
        vector: None,
        ..chunk(0, 9, [0.0, 0.0])
    }];
    chunks.extend(shelf(0, 2, 0.0));
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, None, &passages(", limit: 2"));
    assert_eq!(short_ids(&found), vec![1, 2]);
}

#[test]
fn a_refused_copy_gives_neither_its_row_nor_its_score() {
    // Two chunks of one paragraph; the reader is shown the one with the smaller document ID.
    let mut pair = [0, 1];
    pair.sort_by_key(|id| Library::chunk_id(*id));
    let [shown, refused] = pair;
    let mut chunks = vec![chunk(0, 0, [0.0, 0.0]); 2];
    chunks[refused].vector = Some([9.0, 0.0]);
    chunks[shown].vector = Some([2.0, 0.0]);
    chunks.push(chunk(0, 1, [5.0, 0.0]));
    let library = Arc::new(Library::new(chunks));
    let found = answer(&library, None, &passages(", limit: 2"));
    assert_eq!(short_ids(&found), vec![2, shown]);
    assert_eq!(found.rows[1].1, Some(2.0));
    assert!(!library.every_chunk_read.load(Ordering::Relaxed));
}

#[test]
fn a_chunk_is_asked_about_once_even_when_the_search_falls_back() {
    let library = Arc::new(Library::new(shelf(0, 20, 100.0)));
    let validator = Validator::refusing(CHUNKS, vec![Library::chunk_id(3)]);
    let found = answer(&library, Some(validator.clone()), &passages(", limit: 30"));
    assert_eq!(found.rows.len(), 19);
    let mut asked = validator.asked.load_clone();
    asked.sort_unstable();
    let mut each: Vec<String> = (0..20).map(Library::chunk_id).collect();
    each.sort_unstable();
    assert_eq!(asked, each);
}

#[test]
fn a_page_of_chunks_is_checked_together_but_no_more_than_sixteen() {
    let library = Arc::new(Library::new(shelf(0, 60, 100.0)));
    for limit in [60, 70] {
        let validator = Arc::new(Validator {
            collection: CHUNKS,
            waits: true,
            ..Default::default()
        });
        let query = passages(&format!(", limit: {limit}"));
        answer(&library, Some(validator.clone()), &query);
        assert_eq!(validator.most_active.load(Ordering::Relaxed), 16);
    }
}

/// How often the query hands the thread back before it is done.
fn yields(library: &Arc<Library>, query: &str) -> usize {
    let mut future = Box::pin(run(library, None, query));
    let waker = futures::task::noop_waker();
    let mut context = Context::from_waker(&waker);
    let mut yields = 0;
    while future.as_mut().poll(&mut context).is_pending() {
        yields += 1;
    }
    yields
}

#[test]
fn a_long_search_and_a_long_fallback_yield_after_each_page() {
    let library = Arc::new(Library::new(shelf(0, 160, 1_000.0)));
    assert!(yields(&library, &passages(", limit: 160")) >= 9);
    // The index runs out, and the fallback reads every chunk again.
    assert!(yields(&library, &passages(", limit: 161")) >= 18);
}

#[test]
fn a_chunk_read_that_fails_still_closes_its_stream() {
    // The index runs out, so a page of three reads every chunk after the search.
    for (search_read_fails, full_read_fails) in [(true, false), (false, true)] {
        let mut library = Library::new(shelf(0, 2, 10.0));
        library.search_read_fails = search_read_fails;
        library.full_read_fails = full_read_fails;
        let library = Arc::new(library);
        let query = passages(", limit: 3");
        let searched = library.clone();
        let failed = workers::block_on(async move { run(&searched, None, &query).await }).unwrap();
        assert!(failed.is_err());
        assert_eq!(library.open_streams.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn read_rules_leave_only_the_shown_rows_in_the_counts() {
    let mut chunks = shelf(0, 10, 1_000.0);
    chunks.extend(shelf(1, 3, 500.0));
    let library = Arc::new(Library::new(chunks));
    let report = |rows: u64| {
        json!({
            "iterations": rows + 1,
            "docFetches": rows,
            "fieldFetches": rows * FIELDS,
            "indexFetches": rows.min(1),
            "vectorIndex": "Article__body_chunk_body_v_ASC",
        })
    };
    // The index answers the first page, and the second and third are short.
    for (limit, rows) in [(2, 2), (4, 3), (40, 3)] {
        let query = passages(&format!(", limit: {limit}"));
        let found = answer(&library, refuse_article_0(), &query);
        assert_eq!(found.scan, report(rows), "limit {limit}");
    }
    let everything = (0..13).map(Library::chunk_id).collect();
    for nobody in [
        Validator::refusing(CHUNKS, everything),
        Validator::refusing(PARENTS, vec![Library::parent_id(0), Library::parent_id(1)]),
    ] {
        let found = answer(&library, Some(nobody), &passages(", limit: 2"));
        assert_eq!(found.scan, report(0));
    }
}

#[test]
fn a_short_page_under_read_rules_hands_up_only_its_best_rows() {
    // The index misses article 1, so the page of two falls back though three chunks may show.
    let mut chunks = shelf(0, 2, 1_000.0);
    chunks.extend(shelf(1, 3, 500.0));
    let mut library = Library::new(chunks);
    library.missed.extend([2, 3, 4]);
    let library = Arc::new(library);
    let found = answer(&library, refuse_article_0(), &passages(", limit: 2"));
    assert_eq!(short_ids(&found), vec![2, 3]);
    assert!(library.every_chunk_read.load(Ordering::Relaxed));
    assert_eq!(found.scan["iterations"], json!(3));
    assert_eq!(found.scan["docFetches"], json!(2));
}

#[test]
fn a_vector_of_another_length_fails_like_the_exhaustive_query() {
    let library = Arc::new(Library::new(shelf(0, 2, 10.0)));
    let query = passages(", limit: 1").replace("[1, 0]", "[1, 0, 0]");
    let failed = workers::block_on(async move { run(&library, None, &query).await })
        .unwrap()
        .unwrap_err();
    assert!(failed
        .to_string()
        .contains("source and vector must be of the same length. Source: 2, Vector: 3"));
}
