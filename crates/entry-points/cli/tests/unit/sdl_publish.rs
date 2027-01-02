use std::{fs, thread, time::Duration};

use regolith::sync::Barrier;
use tempfile::TempDir;

use super::SdlGenerateArgs;

const BOOKS: &str = "type Book { title: String pages: Int }\n\ntype Query { books: [Book] }\n";
const AUTHORS: &str = "type Author { name: String }\n\ntype Query { authors: [Author] }\n";

fn publisher(dir: &TempDir) -> SdlGenerateArgs {
    SdlGenerateArgs {
        files: Vec::new(),
        output: dir.path().join("schema.graphql"),
        overwrite: false,
    }
}

fn assert_refusal(args: &SdlGenerateArgs, error: crate::error::Error) {
    let expected = format!(
        "output file {} already exists (use --overwrite to replace)",
        args.output.display()
    );
    assert!(error.to_string().contains(&expected), "{error}");
}

#[test]
#[mantra_macros::req_test("defra.cli.sdl.no_overwrite")]
fn only_one_new_schema_can_claim_the_output() {
    let dir = TempDir::new().unwrap();
    let args = publisher(&dir);
    let ready = Barrier::new(2);
    let publish = |schema: &str| {
        workers::block_on(workers::timeout(Duration::from_secs(5), ready.wait()))
            .unwrap()
            .expect("both publishers must be ready");
        args.write_output(schema)
    };
    let results = thread::scope(|scope| {
        let books = scope.spawn(|| publish(BOOKS));
        let authors = publish(AUTHORS);
        (books.join().unwrap(), authors)
    });

    let (winner, refusal) = match results {
        (Ok(()), Err(error)) => (BOOKS, error),
        (Err(error), Ok(())) => (AUTHORS, error),
        other => panic!("expected exactly one publisher to succeed, got {other:?}"),
    };
    assert_refusal(&args, refusal);
    assert_eq!(fs::read_to_string(&args.output).unwrap(), winner);
}

#[test]
#[mantra_macros::req_test("defra.cli.sdl.no_overwrite")]
fn an_existing_schema_needs_explicit_replacement() {
    let dir = TempDir::new().unwrap();
    let mut args = publisher(&dir);
    fs::write(&args.output, BOOKS).unwrap();

    assert_refusal(&args, args.write_output(AUTHORS).unwrap_err());
    assert_eq!(fs::read_to_string(&args.output).unwrap(), BOOKS);

    args.overwrite = true;
    args.write_output(AUTHORS).unwrap();
    assert_eq!(fs::read_to_string(&args.output).unwrap(), AUTHORS);
}
