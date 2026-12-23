use std::fmt::Debug;
use std::io::Write;
use std::process::{Command, Output};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::NamedTempFile;
use testo::prelude::*;

use crate::test_case::State;

/// Above this many bytes, a payload argument is written to a temporary file
/// and passed through the command's file flag instead of argv: Linux caps one
/// argv entry at 128 KiB, which a large lens or document easily passes.
const FILE_ARGUMENT_BYTES: usize = 64 * 1024;

/// An action's body for the CLI client.
pub trait CliRun {
    fn execute_cli(&self, state: &mut State);
}

/// `A` run through `defra client` commands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Cli<A>(pub A);

impl<A> Action for Cli<A>
where
    A: CliRun + Clone + Debug + Serialize + 'static,
{
    type TState = State;

    fn execute(&self, state: &mut State) {
        self.0.execute_cli(state);
    }
}

impl State {
    /// `State::defra_client` against node `name`, in transaction number
    /// `txn` when the action names one.
    pub fn defra_client_on(
        &self,
        name: &str,
        txn: Option<usize>,
        args: &[&str],
    ) -> crate::Result<Value> {
        self.defra_client_on_harness(name, txn, args)
            .map_err(crate::Error::operation)
    }

    pub(crate) fn defra_client_on_harness(
        &self,
        name: &str,
        txn: Option<usize>,
        args: &[&str],
    ) -> Result<Value, String> {
        self.defra_client_as_harness(name, txn, None, args)
    }

    /// [`State::defra_client_on`] as client identity `identity` when the
    /// action names one.
    pub fn defra_client_as(
        &self,
        name: &str,
        txn: Option<usize>,
        identity: Option<u64>,
        args: &[&str],
    ) -> crate::Result<Value> {
        self.defra_client_as_harness(name, txn, identity, args)
            .map_err(crate::Error::operation)
    }

    pub(crate) fn defra_client_as_harness(
        &self,
        name: &str,
        txn: Option<usize>,
        identity: Option<u64>,
        args: &[&str],
    ) -> Result<Value, String> {
        let output = self
            .defra_client_output(name, txn, identity, args)
            .map_err(|error| error.to_string())?;
        client_result(&output)
    }

    /// [`State::defra_client_as`], keeping the exit status of a failed run.
    pub fn defra_client_status_as(
        &self,
        name: &str,
        txn: Option<usize>,
        identity: Option<u64>,
        args: &[&str],
    ) -> crate::Result<Value> {
        let output = self.defra_client_output(name, txn, identity, args)?;
        client_result(&output).map_err(|stderr| {
            crate::Error::cli(CliFailure {
                stderr,
                status: output.status.code(),
            })
        })
    }

    /// `defra client query` as [`State::defra_client_as`] runs it: what
    /// `query_result` makes of its output.
    pub fn defra_query_as(
        &self,
        name: &str,
        txn: Option<usize>,
        identity: Option<u64>,
        args: &[&str],
    ) -> crate::Result<Value> {
        query_result(&self.defra_client_output(name, txn, identity, args)?)
    }

    fn defra_client_output(
        &self,
        name: &str,
        txn: Option<usize>,
        identity: Option<u64>,
        args: &[&str],
    ) -> crate::Result<Output> {
        let url = self.url_on(name)?;
        let txn = self.txn_id(txn);
        let key = identity.map(crate::scenario::identity::private_key_hex);
        let mut all = Vec::with_capacity(args.len() + 4);
        if let Some(id) = &txn {
            all.extend(["--tx", id.as_str()]);
        }
        if let Some(key) = &key {
            all.extend(["--identity", key.as_str()]);
        }
        all.extend_from_slice(args);
        Ok(self.defra_client(&url, &all))
    }

    /// Runs `defra client <args>` against the node at `url`. The root
    /// directory holds no config, so only the defaults and `--url` apply.
    fn defra_client(&self, url: &str, args: &[&str]) -> Output {
        let binary = crate::rust_binary();
        let rootdir = std::env::temp_dir().join("defra-cli-client-no-config");
        let address = url.trim_start_matches("http://");
        let (args, _files) = prepare_arguments(args);
        Command::new(&binary)
            .arg("--rootdir")
            .arg(&rootdir)
            .args(["--url", address, "client"])
            .args(&args)
            .output()
            .unwrap_or_else(|e| panic!("run {}: {e}", binary.display()))
    }
}

/// The index after the client's leading global options (`--tx`, `--identity`).
fn command_start(args: &[&str]) -> usize {
    let mut index = 0;
    while index < args.len() {
        match args[index] {
            "--tx" | "--identity" => index = (index + 2).min(args.len()),
            "--verbose" => index += 1,
            arg if arg.starts_with("--tx=") || arg.starts_with("--identity=") => index += 1,
            _ => break,
        }
    }
    index
}

/// Rewrites `args` so any payload over [`FILE_ARGUMENT_BYTES`] is passed to
/// the CLI through the file flag Go's CLI has for that command. The returned
/// temporary files must outlive the command.
fn prepare_arguments(args: &[&str]) -> (Vec<String>, Vec<NamedTempFile>) {
    let start = command_start(args);
    let mut out: Vec<String> = args[..start].iter().map(|arg| (*arg).to_owned()).collect();
    let mut files = Vec::new();
    let command = &args[start..];
    match command {
        ["lens", "set", rest @ ..] => {
            out.extend(["lens".to_owned(), "set".to_owned()]);
            rewrite_positionals(
                &mut out,
                &mut files,
                rest,
                &[None, None, Some("--file")],
                &["-f", "--file"],
            );
        }
        ["lens", "add", rest @ ..] => {
            out.extend(["lens".to_owned(), "add".to_owned()]);
            rewrite_positionals(
                &mut out,
                &mut files,
                rest,
                &[Some("--file")],
                &["-f", "--file"],
            );
        }
        ["collection", "patch", rest @ ..] => {
            out.extend(["collection".to_owned(), "patch".to_owned()]);
            rewrite_positionals(
                &mut out,
                &mut files,
                rest,
                &[Some("--patch-file"), Some("--lens-file")],
                &["-p", "--patch-file", "-t", "--lens-file"],
            );
        }
        ["collection", "add", rest @ ..] => {
            out.extend(["collection".to_owned(), "add".to_owned()]);
            rewrite_positionals(
                &mut out,
                &mut files,
                rest,
                &[Some("--file")],
                &["-f", "--file"],
            );
        }
        ["document", rest @ ..] => {
            if let Some(add) = document_add_index(rest) {
                out.push("document".to_owned());
                out.extend(rest[..=add].iter().map(|arg| (*arg).to_owned()));
                rewrite_positionals(
                    &mut out,
                    &mut files,
                    &rest[add + 1..],
                    &[Some("--file")],
                    &["-f", "--file", "--collection-name", "--encrypt-fields"],
                );
            } else {
                out.extend(command.iter().map(|arg| (*arg).to_owned()));
            }
        }
        ["query", rest @ ..] => {
            out.push("query".to_owned());
            rewrite_positionals(
                &mut out,
                &mut files,
                rest,
                &[Some("--file")],
                &["-f", "--file", "-o", "--operation", "-v", "--variables"],
            );
        }
        ["acp", "document", "policy", "add", rest @ ..] => {
            out.extend([
                "acp".to_owned(),
                "document".to_owned(),
                "policy".to_owned(),
                "add".to_owned(),
            ]);
            rewrite_positionals(
                &mut out,
                &mut files,
                rest,
                &[Some("--file")],
                &["-f", "--file", "--nonce"],
            );
        }
        ["view", "add", rest @ ..] => {
            out.extend(["view".to_owned(), "add".to_owned()]);
            rewrite_view_add(&mut out, &mut files, rest);
        }
        _ => out.extend(command.iter().map(|arg| (*arg).to_owned())),
    }
    (out, files)
}

/// Where `document add`'s subcommand sits, after any `--collection-name`.
fn document_add_index(tokens: &[&str]) -> Option<usize> {
    let mut index = 0;
    while index < tokens.len() {
        match tokens[index] {
            "add" => return Some(index),
            "--collection-name" => index += 2,
            arg if arg.starts_with("--collection-name=") => index += 1,
            _ => index += 1,
        }
    }
    None
}

/// Rewrites positional arguments to file flags where the command has one for
/// that position. `value_options` are options that consume the next token.
fn rewrite_positionals(
    out: &mut Vec<String>,
    files: &mut Vec<NamedTempFile>,
    tokens: &[&str],
    file_flags: &[Option<&str>],
    value_options: &[&str],
) {
    let mut position = 0;
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if value_options.contains(&token) {
            out.push(token.to_owned());
            if let Some(value) = tokens.get(index + 1) {
                out.push((*value).to_owned());
                index += 1;
            }
            index += 1;
            continue;
        }
        if token.starts_with('-') && token != "-" {
            out.push(token.to_owned());
            index += 1;
            continue;
        }
        match file_flags.get(position).copied().flatten() {
            Some(flag) if token.len() > FILE_ARGUMENT_BYTES => {
                push_file(out, files, flag, token);
            }
            _ => out.push(token.to_owned()),
        }
        position += 1;
        index += 1;
    }
}

/// `view add` takes its query and SDL through `--query`/`--sdl`, whose file
/// counterparts are `--query-file`/`--sdl-file`.
fn rewrite_view_add(out: &mut Vec<String>, files: &mut Vec<NamedTempFile>, tokens: &[&str]) {
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        match token {
            "--query" | "--sdl" => {
                let file_flag = if token == "--query" {
                    "--query-file"
                } else {
                    "--sdl-file"
                };
                if let Some(value) = tokens.get(index + 1) {
                    if value.len() > FILE_ARGUMENT_BYTES {
                        push_file(out, files, file_flag, value);
                    } else {
                        out.push(token.to_owned());
                        out.push((*value).to_owned());
                    }
                    index += 2;
                } else {
                    out.push(token.to_owned());
                    index += 1;
                }
            }
            "--query-file" | "--sdl-file" | "--lens-cid" => {
                out.push(token.to_owned());
                if let Some(value) = tokens.get(index + 1) {
                    out.push((*value).to_owned());
                    index += 2;
                } else {
                    index += 1;
                }
            }
            _ => {
                out.push(token.to_owned());
                index += 1;
            }
        }
    }
}

/// Writes `value` to a temporary file and appends `flag path` to `out`, keeping
/// the file open until the command finishes.
fn push_file(out: &mut Vec<String>, files: &mut Vec<NamedTempFile>, flag: &str, value: &str) {
    let mut file =
        NamedTempFile::new().unwrap_or_else(|error| panic!("write a large CLI argument: {error}"));
    file.write_all(value.as_bytes())
        .unwrap_or_else(|error| panic!("write a large CLI argument: {error}"));
    file.flush()
        .unwrap_or_else(|error| panic!("write a large CLI argument: {error}"));
    out.push(flag.to_owned());
    out.push(file.path().to_string_lossy().into_owned());
    files.push(file);
}

/// What `defradb <args>` printed, run with no node: a command that reads
/// files on its own host, such as `backup verify`. As [`client_result`].
pub(crate) fn defradb_offline(args: &[&str]) -> Result<Value, String> {
    let binary = crate::rust_binary();
    let rootdir = std::env::temp_dir().join("defra-cli-client-no-config");
    let output = Command::new(&binary)
        .arg("--rootdir")
        .arg(&rootdir)
        .args(args)
        .output()
        .map_err(|e| format!("run {}: {e}", binary.display()))?;
    client_result(&output)
}

/// The GraphQL response `defra client query` printed, which it prints with
/// its errors too, or what it printed to stderr when it printed no response.
/// A response with errors must come with a non-zero exit and `Error: server
/// returned error: <the messages, joined by "; ">` on stderr, and one without
/// errors with a zero exit (`defra.cli.query.error_code`).
fn query_result(output: &Output) -> crate::Result<Value> {
    let response = match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(response) if response.is_object() => response,
        _ => return client_result(output).map_err(crate::Error::operation),
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    let messages: Vec<&str> = response["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|error| error["message"].as_str())
        .collect();
    let reported = format!("Error: server returned error: {}", messages.join("; "));
    match (messages.is_empty(), output.status.success()) {
        (true, true) => Ok(response),
        (true, false) => Err(crate::Error::operation(server_message(&stderr))),
        (false, true) => Err(crate::Error::CliQueryExitedZero(response)),
        (false, false) if stderr.contains(&reported) => Ok(response),
        (false, false) => Err(crate::Error::CliQueryStderr {
            expected: reported,
            stderr: server_message(&stderr),
        }),
    }
}

/// What a `defra client` command printed as JSON (null when it printed
/// nothing, its text when that is not JSON), or the server's error message
/// when it failed.
fn client_result(output: &Output) -> Result<Value, String> {
    match output.status.success() {
        true if output.stdout.trim_ascii().is_empty() => Ok(Value::Null),
        true => Ok(serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            Value::String(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        })),
        false => Err(server_message(&String::from_utf8_lossy(&output.stderr))),
    }
}

/// The server's error message inside a failed run's stderr, without the text
/// the CLI adds around it.
///
/// The CLI logs a failed command (`<timestamp> ERROR defradb: <message>`),
/// then echoes the failure to stderr (`Error: <message>`). The log line
/// carries a timestamp, so the raw text differs between two identical
/// refusals; the message the node returned does not. The echo is read when it
/// is there, and otherwise the logged message; either can run over several
/// lines, so both are followed to the next line the CLI added around them.
fn server_message(stderr: &str) -> String {
    const ECHO: &str = "Error: ";
    let mut lines: Vec<String> = stderr.lines().map(strip_ansi).collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let (start, first) = if let Some(at) = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with(ECHO))
    {
        let line = lines[at].trim_start();
        (at, line[ECHO.len()..].to_owned())
    } else if let Some(at) = lines.iter().position(|line| is_log_line(line)) {
        (at, tracing_message(&lines[at]).unwrap_or_default())
    } else {
        return lines.join("\n").trim().to_owned();
    };
    let mut message = first;
    for line in &lines[start + 1..] {
        if is_log_line(line) {
            break;
        }
        message.push('\n');
        message.push_str(line);
    }
    message
}

/// Whether `line` starts a tracing log line.
fn is_log_line(line: &str) -> bool {
    tracing_message(line).is_some()
}

/// `line` without its ANSI escape sequences.
fn strip_ansi(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            text.push(c);
            continue;
        }
        // CSI: `ESC [ parameters… final-byte`, the only kind tracing uses.
        if chars.next() != Some('[') {
            continue;
        }
        for next in chars.by_ref() {
            if ('\u{40}'..='\u{7e}').contains(&next) {
                break;
            }
        }
    }
    text
}

/// The message of a tracing log line (`<prefix> <LEVEL> <target>: <message>`),
/// with the prefix — a timestamp, say — skipped without being parsed. Only
/// the first few tokens are read, so prose is not mistaken for a log line.
fn tracing_message(line: &str) -> Option<String> {
    const LEVELS: [&str; 5] = ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"];
    // A log line's prefix is a timestamp, a few tokens at most. Reading no
    // further keeps a sentence that happens to hold one of these words from
    // being read as a log line.
    const PREFIX_TOKENS: usize = 8;
    let mut rest = line;
    for _ in 0..PREFIX_TOKENS {
        rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let token = &rest[..end];
        rest = &rest[end..];
        if LEVELS.contains(&token) {
            // `<target>: <message>`; a target holds no space, and the
            // message is kept as printed, trailing spaces and all.
            return rest
                .trim_start()
                .split_once(": ")
                .map(|(_, message)| message.to_owned());
        }
    }
    None
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    use serde_json::json;

    use super::{client_result, prepare_arguments, query_result, server_message};

    #[test]
    fn a_large_lens_configuration_is_passed_by_file_in_its_position() {
        let large = format!("{{{}}}", "x".repeat(70 * 1024));
        let args = ["--tx", "7", "lens", "set", "src", "dst", large.as_str()];
        let (rewritten, files) = prepare_arguments(&args);
        assert_eq!(rewritten.len(), 8);
        assert_eq!(
            rewritten[..6].join(" "),
            "--tx 7 lens set src dst".to_string()
        );
        assert_eq!(rewritten[6], "--file");
        assert_eq!(files.len(), 1);
        let written = std::fs::read_to_string(files[0].path()).unwrap();
        assert_eq!(written, large);
    }

    #[test]
    fn small_arguments_are_left_in_place() {
        let args = ["lens", "add", "{\"Lenses\":[]}"];
        let (rewritten, files) = prepare_arguments(&args);
        assert_eq!(rewritten.join(" "), args.join(" "));
        assert!(files.is_empty());
    }

    #[test]
    fn a_large_collection_patch_and_migration_use_their_file_flags() {
        let large = "x".repeat(70 * 1024);
        let args = ["collection", "patch", large.as_str(), large.as_str()];
        let (rewritten, files) = prepare_arguments(&args);
        assert_eq!(rewritten.len(), 6);
        assert_eq!(rewritten[..2].join(" "), "collection patch");
        assert_eq!(rewritten[2], "--patch-file");
        assert_eq!(rewritten[4], "--lens-file");
        assert_eq!(files.len(), 2);
    }

    const REFUSED: &str = r#"{"errors": [{"message": "a"}, {"message": "b"}], "data": null}"#;

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn errors_with_a_failed_exit_and_their_stderr_are_the_response() {
        let printed = output(1, REFUSED, "Error: server returned error: a; b\n");
        assert_eq!(
            query_result(&printed).unwrap()["errors"][1],
            json!({"message": "b"})
        );
    }

    #[test]
    fn errors_with_a_zero_exit_fail() {
        let printed = output(0, REFUSED, "");
        let error = query_result(&printed).unwrap_err();
        assert!(matches!(error, crate::Error::CliQueryExitedZero(_)));
        assert!(error.to_string().contains("exited zero"));
    }

    #[test]
    fn errors_without_their_stderr_fail() {
        let printed = output(1, REFUSED, "Error: something else\n");
        let error = query_result(&printed).unwrap_err();
        assert!(matches!(error, crate::Error::CliQueryStderr { .. }));
        assert!(error.to_string().contains("stderr lacks"));
    }

    #[test]
    fn data_with_a_failed_exit_fails_with_the_servers_message() {
        let printed = output(1, r#"{"data": {"User": []}}"#, "Error: boom\n");
        assert_eq!(query_result(&printed).unwrap_err().to_string(), "boom");
    }

    /// The CLI logs the failure with a timestamp and then echoes it; two
    /// identical refusals differ in the first line alone, and a test that
    /// compares them byte for byte needs only the node's message.
    #[test]
    fn two_identical_refusals_have_the_same_server_message() {
        let log = |at: &str| {
            format!(
                "\u{1b}[2m{at}\u{1b}[0m \u{1b}[31mERROR\u{1b}[0m \u{1b}[2mdefradb\u{1b}[0m\u{1b}[2m:\u{1b}[0m server returned error: not authorized to perform operation. Permission: add-nac-relation\nError: server returned error: not authorized to perform operation. Permission: add-nac-relation\n"
            )
        };
        let first = output(1, r#"{"data": null}"#, &log("2026-12-13T16:23:07.207126Z"));
        let second = output(1, r#"{"data": null}"#, &log("2026-12-13T16:23:08.991001Z"));
        assert_eq!(
            client_result(&first).unwrap_err(),
            client_result(&second).unwrap_err()
        );
        assert_eq!(
            client_result(&first).unwrap_err(),
            "server returned error: not authorized to perform operation. Permission: add-nac-relation"
        );
    }

    /// A message that runs over several lines keeps all of them: the cause
    /// below the refusal is matched like the refusal is.
    #[test]
    fn a_multi_line_message_keeps_every_line() {
        let stderr = concat!(
            "2026-12-13T16:52:23.021151Z ERROR defradb: server returned error: ",
            "invalid patch: collection name cannot be mutated. NewName: , OldName: Users\n",
            "collection name can't be empty\n",
            "Error: server returned error: invalid patch: ",
            "collection name cannot be mutated. NewName: , OldName: Users\n",
            "collection name can't be empty\n",
        );
        assert_eq!(
            server_message(stderr),
            concat!(
                "server returned error: invalid patch: ",
                "collection name cannot be mutated. NewName: , OldName: Users\n",
                "collection name can't be empty",
            )
        );
        let without_echo = concat!(
            "2026-12-13T16:52:23.021151Z ERROR defradb: server returned error: boom\n",
            "collection name can't be empty\n",
        );
        assert_eq!(
            server_message(without_echo),
            "server returned error: boom\ncollection name can't be empty"
        );
    }

    /// What the node returned is kept as printed: a reason can end in a space
    /// (`ProposedName: `), and a test matches that space.
    #[test]
    fn the_message_keeps_its_trailing_space() {
        let stderr = "\u{1b}[2m2026-12-13T16:23:07Z\u{1b}[0m \u{1b}[31mERROR\u{1b}[0m defradb: mutating an existing field is not supported. ProposedName: \nError: mutating an existing field is not supported. ProposedName: \n";
        assert_eq!(
            server_message(stderr),
            "mutating an existing field is not supported. ProposedName: "
        );
    }

    /// Without the `Error:` echo the logged line still yields the message:
    /// the timestamp and level are dropped by position, not by format.
    #[test]
    fn a_logged_failure_without_an_echo_yields_its_message() {
        let stderr =
            "\u{1b}[2m2026-12-13T16:23:07Z\u{1b}[0m \u{1b}[31mERROR\u{1b}[0m defradb: boom\n";
        assert_eq!(server_message(stderr), "boom");
        let plain =
            "\u{1b}[2msome future stamp\u{1b}[0m   \u{1b}[31mERROR\u{1b}[0m defradb: boom\n";
        assert_eq!(server_message(plain), "boom");
    }

    /// A failed run with no log line and no echo keeps all it printed, so a
    /// reason a test can still match is never thrown away.
    #[test]
    fn a_failure_without_a_log_line_keeps_its_text() {
        assert_eq!(
            server_message("refused: no such collection\n"),
            "refused: no such collection"
        );
    }

    /// Standard output is the command's own output and is never rewritten.
    #[test]
    fn success_output_is_left_alone() {
        let printed = output(0, "collection: Users\n", "a warning\n");
        assert_eq!(client_result(&printed).unwrap(), json!("collection: Users"));
    }

    #[test]
    fn data_with_a_zero_exit_is_the_response() {
        let printed = output(0, r#"{"data": {"User": []}}"#, "");
        assert_eq!(
            query_result(&printed).unwrap(),
            json!({"data": {"User": []}})
        );
    }
}

/// A `defra client` run that failed: what it printed to stderr and its exit
/// status (`None` when it was killed by a signal or never ran).
#[derive(Clone, Debug)]
pub struct CliFailure {
    pub stderr: String,
    pub status: Option<i32>,
}
