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

#[test]
#[mantra_macros::req_test("defra.cli.sdl.replacement")]
fn failed_replacement_keeps_the_complete_schema() {
    use std::io::{self, Write};

    let dir = TempDir::new().unwrap();
    let mut args = publisher(&dir);
    args.overwrite = true;
    fs::write(&args.output, BOOKS).unwrap();

    let error = args
        .write_output_with(&mut |file| {
            file.write_all(b"type Author {")?;
            assert_eq!(fs::read_to_string(&args.output).unwrap(), BOOKS);
            Err(io::Error::other("stopped after prefix"))
        })
        .unwrap_err();
    let crate::error::Error::WriteSdl { path, source } = error else {
        panic!("expected output error, got {error}");
    };
    assert_eq!(path, args.output);
    assert_eq!(source.to_string(), "stopped after prefix");
    assert_eq!(fs::read_to_string(&args.output).unwrap(), BOOKS);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
#[mantra_macros::req_test("defra.cli.sdl.replacement")]
fn successful_replacement_publishes_only_complete_output() {
    use std::io::Write;

    let dir = TempDir::new().unwrap();
    let mut args = publisher(&dir);
    args.overwrite = true;
    fs::write(&args.output, BOOKS).unwrap();
    args.write_output_with(&mut |file| {
        file.write_all(AUTHORS.as_bytes())?;
        assert_eq!(fs::read_to_string(&args.output).unwrap(), BOOKS);
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read_to_string(&args.output).unwrap(), AUTHORS);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
#[mantra_macros::req_test("defra.cli.sdl.replacement")]
fn overwrite_of_a_missing_schema_uses_normal_file_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let mut args = publisher(&dir);
    let ordinary = dir.path().join("ordinary.graphql");
    fs::write(&ordinary, BOOKS).unwrap();
    args.overwrite = true;
    args.write_output(AUTHORS).unwrap();
    assert_eq!(fs::read_to_string(&args.output).unwrap(), AUTHORS);
    assert_eq!(
        fs::metadata(&args.output).unwrap().permissions().mode() & 0o777,
        fs::metadata(ordinary).unwrap().permissions().mode() & 0o777
    );
}

#[cfg(unix)]
#[test]
#[mantra_macros::req_test("defra.cli.sdl.replacement")]
fn authorized_replacement_keeps_symlinks_and_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = TempDir::new().unwrap();
    let mut args = publisher(&dir);
    args.overwrite = true;
    let target = dir.path().join("shared.graphql");
    fs::write(&target, BOOKS).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    symlink("shared.graphql", &args.output).unwrap();
    args.write_output(AUTHORS).unwrap();
    assert!(args.output.is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), AUTHORS);
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}
