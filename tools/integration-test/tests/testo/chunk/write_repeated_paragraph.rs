//! A paragraph a text holds twice is one chunk document, with one `_docID`
//! (`defra.chunk.write.repeated_paragraph`).

use integration_test::actions::{Actions, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{add_article, add_article_collection, update_article, CHUNKS};

fn paragraph(i: usize) -> String {
    format!("Paragraph {i} is about rivers and nothing else.")
}

/// The article shows exactly these three chunks, each `_docID` named after its paragraph.
fn three_chunks() -> Actions {
    let rows: Vec<_> = (0..3)
        .map(|i| {
            let text = match i {
                2 => paragraph(i),
                _ => format!("{}\n\n", paragraph(i)),
            };
            json!({ "_docID": m::same(&format!("paragraph{i}")), "text": text })
        })
        .collect();
    Request {
        request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID text }} }}").into(),
        expected_data: json!({ CHUNKS: rows }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.write.repeated_paragraph")]
fn a_paragraph_written_twice_is_one_chunk() {
    let twice = [paragraph(0), paragraph(1), paragraph(0), paragraph(2)].join("\n\n");
    let once = [paragraph(0), paragraph(1), paragraph(2)].join("\n\n");
    TestCase::from_actions(vec![
        add_article_collection(),
        add_article(&twice, "article"),
        three_chunks(),
        update_article("article", &once),
        three_chunks(),
    ])
    .execute();
}
