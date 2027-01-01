//! How often a view's query reads the children of a relation list with a
//! `limit`.

use super::*;

const AUTHORS: usize = 4;
const BOOKS_EACH: usize = 3;

/// Four authors with three books each, written round-robin.
fn library() -> Arc<IndexedSideFetcher> {
    let author = |index: usize| format!("Author {index}");
    Arc::new(IndexedSideFetcher {
        people: (0..AUTHORS).map(|index| person(&author(index))).collect(),
        books: (0..AUTHORS * BOOKS_EACH)
            .map(|index| book(&format!("Book {index}"), &author(index % AUTHORS)))
            .collect(),
        publishers: Vec::new(),
        book_reads: AtomicUsize::new(0),
    })
}

/// The rows of a view over `Person { name authoredBooks(limit: 2) { title } }`
/// and how many books it read, reading its list once or, as an ordinary query
/// does, once per author.
async fn view_rows(books: CollectionVersion, read_once: bool) -> (Vec<serde_json::Value>, usize) {
    let fetcher = library();
    let planner = Planner::new(vec![people(), books, publishers()]).with_fetcher(fetcher.clone());
    let query = json!({
        "Name": "Person",
        "Fields": [
            { "Name": "name", "Alias": null },
            {
                "Name": "authoredBooks",
                "Alias": null,
                "Fields": [{ "Name": "title", "Alias": null }],
                "Limit": 2,
            },
        ],
    });
    let mut select =
        planner.order_view_source("AuthorView", planner.stored_select(&query).unwrap());
    for field in &mut select.fields {
        if let crate::mapper::Requestable::Select(list) = field {
            assert!(list.read_once);
            list.read_once = read_once;
        }
    }
    let mut planned = planner.plan_with_index_info(&select).unwrap();
    let keys = std::mem::take(&mut planned.aggregate_internal_keys);
    let (rows, _) = run(planner.finish_view_rows(planned.plan, select, keys)).await;
    (rows, fetcher.book_reads.load(Ordering::SeqCst))
}

/// Each author keeps the two books with the smallest docIDs, and no book is
/// read twice, with and without an index on the relation.
#[test]
fn a_views_limited_list_reads_each_child_once() {
    workers::block_on(async {
        let (per_author, reads) = view_rows(books(), false).await;
        assert_eq!(reads, AUTHORS * AUTHORS * BOOKS_EACH);
        assert_eq!(per_author.len(), AUTHORS);
        for row in &per_author {
            assert_eq!(row["authoredBooks"].as_array().unwrap().len(), 2, "{row}");
        }

        for books in [books(), books_with_parent_fk_index()] {
            let (rows, reads) = view_rows(books, true).await;
            assert_eq!(rows, per_author);
            assert_eq!(reads, AUTHORS * BOOKS_EACH);
        }
    })
    .unwrap()
}
