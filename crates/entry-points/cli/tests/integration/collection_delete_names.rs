use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use clap::Parser;
use cli::cli::{Cli, Command};
use cli::commands::client::{ClientCommand, ClientContext};

fn delete(args: &[&str]) -> (Result<(), String>, Option<String>) {
    let argv = ["defradb", "client", "collection", "delete"];
    let cli = match Cli::try_parse_from(argv.into_iter().chain(args.iter().copied())) {
        Ok(cli) => cli,
        Err(error) => return (Err(error.to_string()), None),
    };
    let Command::Client(client) = cli.command else {
        panic!("expected client command");
    };
    let ClientCommand::Collection(collection) = client.command else {
        panic!("expected collection command");
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let ctx = ClientContext {
        url: format!("http://{}", listener.local_addr().unwrap()),
        auth_token: None,
        identity_key_bytes: None,
        authorized_account: None,
        tx_id: None,
        verbose: false,
        edge: edge::testing::edge(),
    };
    thread::scope(|scope| {
        let command = scope.spawn(|| ctx.edge.block_on(collection.execute(&ctx)).unwrap());
        let timeout = Duration::from_secs(5);
        let deadline = Instant::now() + timeout;
        let request = loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(timeout)).unwrap();
                    let mut lines = BufReader::new(&stream).lines();
                    let first = lines.next().expect("request line").unwrap();
                    for line in lines {
                        if line.unwrap().is_empty() {
                            break;
                        }
                    }
                    stream
                        .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                        .unwrap();
                    break Some(first);
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    if command.is_finished() || Instant::now() >= deadline {
                        break None;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        drop(listener);
        let result = command.join().unwrap().map_err(|error| error.to_string());
        (result, request)
    })
}

#[test]
#[mantra_macros::req_test("defra.cli.client.delete_names")]
fn delete_accepts_flag_names_and_the_positional_form() {
    for (args, names, active_only) in [
        (&["--collection-name", "Users"][..], "Users", false),
        (
            &[
                "--collection-name",
                "Users,Books",
                "--collection-name",
                "Authors",
                "--active-only",
            ],
            "Users%2CBooks%2CAuthors",
            true,
        ),
        (&["Users,Books"], "Users%2CBooks", false),
    ] {
        let (result, request) = delete(args);
        result.unwrap_or_else(|error| panic!("{args:?}: {error}"));
        assert_eq!(
            request,
            Some(format!(
                "DELETE /api/v0/collections?name={names}&active-only={active_only} HTTP/1.1"
            )),
            "{args:?}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.client.delete_names")]
fn delete_rejects_missing_or_mixed_name_sources() {
    for args in [
        &[][..],
        &["Users", "--collection-name", "Books"],
        &["--collection-name", ", ,"],
        &[", ,"],
    ] {
        let (result, request) = delete(args);
        assert_eq!(request, None, "{args:?} must fail before sending a request");
        assert!(result.is_err(), "accepted {args:?}");
    }
}
