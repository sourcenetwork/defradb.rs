//! Reading a chunked text in order: the chunks around a chunk, and a page at a
//! time (`defra.chunk.order`).

use integration_test::actions::{Actions, Request};
use integration_test::m;
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::support::{add_article, add_article_collection, body, on, update_article, CHUNKS};

/// The chunk at `i` of a `paragraphs`-long body: every chunk but the last keeps
/// the blank line that follows its paragraph.
fn chunk(i: usize, paragraphs: usize) -> String {
    let paragraph = format!("Paragraph {i} is about rivers and nothing else.");
    if i + 1 == paragraphs {
        paragraph
    } else {
        format!("{paragraph}\n\n")
    }
}

/// Reads the chunk of each paragraph, naming its docID `chunk0` up, in text
/// order.
fn read_chunk_ids(paragraphs: usize) -> Actions {
    let mut common = on(None);
    common.capture = (0..paragraphs)
        .map(|i| (format!("chunk{i}"), format!("/data/{CHUNKS}/{i}/_docID")))
        .collect();
    Request {
        request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID }} }}").into(),
        expected_data: json!({ CHUNKS: m::length(paragraphs as u64) }),
        common,
        ..Default::default()
    }
    .into()
}

/// A `context` read of the chunks of the one article.
fn context_of(arguments: &str) -> Request {
    Request {
        request: Text::concat([
            Text::from(format!("query {{ {CHUNKS}(filter: {{_sourceID: {{_eq: \"")),
            Text::reference("article"),
            Text::from(format!(
                "\"}}}}) {{ text context{arguments} {{ place offset text }} }} }}"
            )),
        ]),
        common: on(None),
        ..Default::default()
    }
}

/// A `page` read of the one article, one row so the page's items show once.
fn page_of(arguments: Text) -> Request {
    Request {
        request: Text::concat([
            Text::from(format!("query {{ {CHUNKS}(filter: {{_sourceID: {{_eq: \"")),
            Text::reference("article"),
            Text::from("\"}}, limit: 1) { page("),
            arguments,
            Text::from(") { text token } } }"),
        ]),
        common: on(None),
        ..Default::default()
    }
}

/// A page argument naming the chunk `capture` as its `from`.
fn from_chunk(capture: &str, rest: &str) -> Text {
    Text::concat([
        Text::from("from: \""),
        Text::reference(capture),
        Text::from(format!("\"{rest}")),
    ])
}

/// A page argument continuing from the token named `capture`.
fn from_token(capture: &str, rest: &str) -> Text {
    Text::concat([
        Text::from("token: \""),
        Text::reference(capture),
        Text::from(format!("\"{rest}")),
    ])
}

/// Names the token the page ended on, for the page after it to continue from.
fn capture_token(request: &mut Request) {
    request.common.capture = [(
        "token".to_string(),
        format!("/data/{CHUNKS}/0/page/1/token"),
    )]
    .into_iter()
    .collect();
}

fn item(place: i64, offset: i64, text: &str) -> Value {
    json!({ "place": place, "offset": offset, "text": text })
}

fn page_item(text: &str, token: Value) -> Value {
    json!({ "text": text, "token": token })
}

/// A `context` read of the article's chunks expecting `rows`, in any order,
/// since a chunk scan has no order of its own.
fn context_rows(rows: Value) -> Request {
    let mut read = context_of("");
    read.expected_data = json!({ CHUNKS: rows });
    read.common.unordered = vec![format!("/data/{CHUNKS}")];
    read
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.context")]
fn a_hit_shows_the_chunks_around_it() {
    let around = context_rows(json!([
        {
            "text": chunk(0, 3),
            "context": [
                item(0, 0, &chunk(0, 3)),
                item(0, 1, &chunk(1, 3)),
            ],
        },
        {
            "text": chunk(1, 3),
            "context": [
                item(1, -1, &chunk(0, 3)),
                item(1, 0, &chunk(1, 3)),
                item(1, 1, &chunk(2, 3)),
            ],
        },
        {
            "text": chunk(2, 3),
            "context": [
                item(2, -1, &chunk(1, 3)),
                item(2, 0, &chunk(2, 3)),
            ],
        },
    ]));
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&body(3, "rivers"), "article"),
        around.into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.context")]
fn a_paragraph_written_twice_has_one_context_per_place() {
    let written = [
        "This paragraph is written out word for word again.\n\n",
        "This paragraph is written only once in the middle.\n\n",
        "This paragraph is written out word for word again.\n\n",
        "This last paragraph ends the text.",
    ];
    let around = context_rows(json!([
        {
            "text": written[0],
            "context": [
                item(0, 0, written[0]),
                item(0, 1, written[1]),
                item(2, -1, written[1]),
                item(2, 0, written[2]),
                item(2, 1, written[3]),
            ],
        },
        {
            "text": written[1],
            "context": [
                // The paragraph written twice is one chunk document, met at
                // place 0 and again at place 2; a window reaching both places
                // names it at both offsets.
                item(1, -1, written[0]),
                item(1, 0, written[1]),
                item(1, 1, written[2]),
            ],
        },
        {
            "text": written[3],
            "context": [
                item(3, -1, written[2]),
                item(3, 0, written[3]),
            ],
        },
    ]));
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&written.join(""), "article"),
        around.into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.page")]
fn a_page_reads_the_chunks_after_a_chunk() {
    let mut forward = page_of(from_chunk("chunk0", ", direction: FORWARD, limit: 2"));
    forward.expected_data = json!({ CHUNKS: [{
        "page": [
            page_item(&chunk(0, 4), Value::Null),
            page_item(&chunk(1, 4), m::nonempty_string()),
        ],
    }] });
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&body(4, "rivers"), "article"),
        read_chunk_ids(4),
        forward.into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.page")]
fn a_page_reads_the_chunks_before_a_chunk() {
    let mut backward = page_of(from_chunk("chunk2", ", direction: BACKWARD, limit: 2"));
    backward.expected_data = json!({ CHUNKS: [{
        "page": [
            page_item(&chunk(1, 4), Value::Null),
            page_item(&chunk(0, 4), Value::Null),
        ],
    }] });
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&body(4, "rivers"), "article"),
        read_chunk_ids(4),
        backward.into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.token")]
fn a_token_reads_the_page_after_it() {
    let mut first = page_of(from_chunk("chunk0", ", direction: FORWARD, limit: 2"));
    first.expected_data = json!({ CHUNKS: [{ "page": [
        page_item(&chunk(0, 4), Value::Null),
        page_item(&chunk(1, 4), m::nonempty_string()),
    ] }] });
    capture_token(&mut first);
    let mut next = page_of(from_token("token", ", direction: FORWARD, limit: 2"));
    next.expected_data = json!({ CHUNKS: [{ "page": [
        page_item(&chunk(2, 4), Value::Null),
        page_item(&chunk(3, 4), Value::Null),
    ] }] });
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&body(4, "rivers"), "article"),
        read_chunk_ids(4),
        first.into(),
        next.into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.token_stale")]
fn a_token_from_before_an_edit_fails() {
    let mut first = page_of(from_chunk("chunk0", ", direction: FORWARD, limit: 2"));
    first.expected_data = json!({ CHUNKS: [{ "page": [
        page_item(&chunk(0, 4), Value::Null),
        page_item(&chunk(1, 4), m::nonempty_string()),
    ] }] });
    capture_token(&mut first);
    let mut stale = page_of(from_token("token", ", direction: FORWARD, limit: 2"));
    stale.expected_error = Some(
        "chunk page token is stale: the text of Article.body has changed since the token was issued"
            .to_string(),
    );
    stale.expected_error_code = Some("chunk_page_token_stale".to_string());
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&body(4, "rivers"), "article"),
        read_chunk_ids(4),
        first.into(),
        update_article("article", &body(5, "rivers")),
        stale.into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.one_source")]
fn context_needs_one_source() {
    let unfiltered = Request {
        request: format!("query {{ {CHUNKS} {{ text context {{ text }} }} }}").into(),
        expected_error: Some(format!(
            "context and page need one source: filter by a single _sourceID with _eq. \
             Collection: {CHUNKS}"
        )),
        common: on(None),
        ..Default::default()
    };
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&body(3, "rivers"), "article"),
        unfiltered.into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.order.unknown")]
fn page_refuses_an_unknown_direction() {
    let mut refused = page_of(Text::from("direction: SIDEWAYS"));
    refused.expected_error = Some("direction must be FORWARD or BACKWARD".to_string());
    let mut no_limit = page_of(from_chunk("chunk0", ", limit: 0"));
    no_limit.expected_error = Some("limit must be between 1 and 1000".to_string());
    let mut both = page_of(Text::concat([
        from_chunk("chunk0", ", "),
        from_token("chunk1", ""),
    ]));
    both.expected_error = Some("page takes from or token, not both".to_string());
    let mut negative = context_of("(before: -1)");
    negative.expected_error =
        Some("before, after and limit must be between 0 and 1000".to_string());
    let mut extra = context_of("(until: 2)");
    extra.expected_error = Some("context takes before and after only".to_string());
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&body(3, "rivers"), "article"),
        read_chunk_ids(3),
        refused.into(),
        no_limit.into(),
        both.into(),
        negative.into(),
        extra.into(),
    ])
    .execute();
}
