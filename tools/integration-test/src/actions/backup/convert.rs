//! The `backup.convertGoStore` op: `defradb-convert` run on a Go node's
//! archived store, as a user runs it (`defra.backup.convert`).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use defra_core::block::generate_cid_from_bytes;
use kovan_channel::RecvDeadline;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::launcher::kill_process_tree;
use crate::process::wait_exit;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Far longer than a fixture's conversion takes: a child still running then is
/// hung.
const DEADLINE: Duration = Duration::from_secs(60);

/// Badger's data key rotation period (`EncryptionKeyRotationDuration` of its
/// default options), which the Go node runs with.
const ROTATION: Duration = Duration::from_secs(10 * 24 * 60 * 60);

/// The `backup.convertGoStore` op: a Go node's archived root unpacked into a
/// directory of the test's own and converted by the `defradb-convert` binary
/// `DEFRA_CONVERT_BINARY` names, the backup kept under `file` and answered with
/// `{"cid": <the CID of the file's bytes>}`. A refusal's error is the
/// converter's own text, with the unpacked root written `<root>`.
///
/// Whether the converter succeeds or refuses, the action fails if any file of
/// the unpacked root was changed, added or removed. The converter writes into a
/// directory of this conversion's own, so conversions may run side by side: the
/// action fails too if a refusal leaves a file there, or a conversion one other
/// than its backup, which is then moved to where verify and import read it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertGoStore {
    /// The host path of the node root's `node.tar.zst`
    /// (`tools/go-convert`'s fixtures).
    pub archive: String,
    /// The node's keyring password, handed over as `DEFRA_KEYRING_SECRET`.
    pub secret: String,
    #[serde(default)]
    pub include_keys: bool,
    /// `--created`; the time of the conversion when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<u64>,
    /// The name the backup is kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Give `-o` a path inside the unpacked node root.
    #[serde(default)]
    pub inside_root: bool,
    /// Give `-o` a path that reaches the unpacked root's `data` directory
    /// through a symlinked directory outside the root, which a refusal writes
    /// `<link>`.
    #[serde(default)]
    pub through_symlink: bool,
    /// Make every data key of the store this old before converting it, a Go
    /// duration such as `480h`, with the command `DEFRA_CONVERT_AGE_BINARY`
    /// names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_key_age: Option<String>,
    /// Whether the data keys, read back from disk after `data_key_age`, must be
    /// past Badger's ten-day rotation period or below it: what the test needs,
    /// whatever age it asked for.
    #[serde(default)]
    pub data_key_past_rotation: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    /// The error must be `expected_error` whole, not only contain it.
    #[serde(default)]
    pub whole_error: bool,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ConvertGoStore {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let converter = binary("DEFRA_CONVERT_BINARY", "./cmd/defradb-convert");
        let backup = state.backups.path(&self.file, false)?;
        let backups = backup.parent().expect("a backup path is in a directory");
        let scratch = tempfile::Builder::new()
            .prefix("go-node-")
            .tempdir_in(backups)
            .map_err(io("make a directory for the Go node"))?;
        let root = scratch.path();
        unpack(Path::new(&self.archive), root).map_err(io("unpack the Go node's archive"))?;
        if let Some(age) = &self.data_key_age {
            let mut command =
                Command::new(binary("DEFRA_CONVERT_AGE_BINARY", "./cmd/age-data-keys"));
            let mut printed = tempfile::tempfile().map_err(io("make a file for the age"))?;
            command
                .arg("-age")
                .arg(age)
                .arg(root)
                .env("DEFRA_KEYRING_SECRET", &self.secret)
                .stdout(printed.try_clone().map_err(io("share the age's file"))?);
            let (status, stderr) = run_to_end(command)?;
            assert!(
                status.success(),
                "ageing the data keys ended with {status}: {stderr}"
            );
            let mut text = String::new();
            printed
                .rewind()
                .and_then(|()| printed.read_to_string(&mut text))
                .map_err(io("read the age of the data keys"))?;
            self.assert_age(&text);
        }

        let name = backup.file_name().expect("a backup path names a file");
        // Held until the run is over: dropping the directory removes the link.
        let linked = match self.through_symlink {
            true => Some(data_link(root, backups).map_err(io("link to the Go node's data"))?),
            false => None,
        };
        let output = tempfile::Builder::new()
            .prefix("out-")
            .tempdir_in(backups)
            .map_err(io("make a directory for the backup"))?;
        let out = match &linked {
            Some((_, link)) => link.join(name),
            None if self.inside_root => root.join(name),
            None => output.path().join(name),
        };
        let mut command = Command::new(converter);
        command
            .stdout(Stdio::null())
            .arg(root)
            .arg("-o")
            .arg(&out)
            .env("DEFRA_KEYRING_SECRET", &self.secret);
        if self.include_keys {
            command.arg("--include-keys");
        }
        if let Some(created) = self.created {
            command.arg("--created").arg(created.to_string());
        }
        let snapshot = || files(root).map_err(io("read the Go node's files"));
        let store = snapshot()?;
        let (status, stderr) = run_to_end(command)?;
        let changed = changes(&store, &snapshot()?);
        assert!(
            changed.is_empty(),
            "the conversion changed the Go store: {}",
            changed.join(", ")
        );
        let left = names(output.path()).map_err(io("list the backup's directory"))?;
        match status.code() {
            Some(0) => {
                assert_eq!(
                    left,
                    BTreeSet::from([name.to_owned()]),
                    "a conversion left another file beside its backup"
                );
                std::fs::rename(&out, &backup).map_err(io("keep the converted backup"))?;
                let bytes = std::fs::read(&backup).map_err(io("read the converted backup"))?;
                let cid = generate_cid_from_bytes(&bytes)
                    .map_err(|e| Failure::operation(e.to_string()))?;
                Ok(json!({ "cid": cid.to_string() }))
            }
            // The converter's own refusals exit 1.
            Some(1) => {
                assert_eq!(
                    left,
                    BTreeSet::new(),
                    "a refused conversion left a file behind"
                );
                let error = stderr.trim_end();
                let error = error.strip_prefix("error: ").unwrap_or(error);
                let mut error = error.replace(&*root.to_string_lossy(), "<root>");
                if let Some((_, link)) = &linked {
                    error = error.replace(&*link.to_string_lossy(), "<link>");
                }
                match &self.expected_error {
                    Some(expected) if self.whole_error && *expected != error => {
                        Ok(json!({ "notTheWholeError": error }))
                    }
                    _ => Err(Failure::operation(error)),
                }
            }
            _ => panic!("defradb-convert ended with {status}: {stderr}"),
        }
    }
}

impl ConvertGoStore {
    /// Fails unless the age `age-data-keys` read back from disk, in the seconds
    /// it `printed`, is on the side of [`ROTATION`] the test needs.
    fn assert_age(&self, printed: &str) {
        let age: i64 = printed
            .trim()
            .parse()
            .unwrap_or_else(|e| panic!("age-data-keys printed no age: {printed:?}: {e}"));
        let rotation = ROTATION.as_secs() as i64;
        let (held, needed) = match self.data_key_past_rotation {
            true => (age > rotation, "past"),
            false => (age < rotation, "below"),
        };
        assert!(
            held,
            "the data keys are {age}s old on disk, not {needed} the {rotation}s rotation period"
        );
    }
}

impl Action for ConvertGoStore {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Says in an I/O error what the action was doing.
trait IoFailure: Fn(std::io::Error) -> crate::Error {}

impl<F> IoFailure for F where F: Fn(std::io::Error) -> crate::Error {}

fn io(doing: &str) -> impl IoFailure + '_ {
    move |error| Failure::operation(format!("could not {doing}: {error}"))
}

/// The binary `variable` names. Nothing is built here: the nextest setup script
/// builds it once per run, and CI hands it over.
fn binary(variable: &str, package: &str) -> PathBuf {
    let named = std::env::var_os(variable).map(PathBuf::from);
    match named {
        Some(path) if path.is_file() => path,
        named => panic!(
            "no binary for {variable} ({}): run this test with cargo nextest on a machine with Go, \
             whose setup script builds it, or set {variable} to one built with \
             `cd tools/go-convert && go build -o <path> {package}`",
            named.map_or_else(
                || "not set".to_owned(),
                |path| format!("{} is not a file", path.display())
            )
        ),
    }
}

/// Runs `command`, its stdout already placed, in a process group of its own and
/// answers its status and stderr, killing the group and failing the test if it
/// outlasts [`DEADLINE`].
fn run_to_end(mut command: Command) -> crate::Result<(ExitStatus, String)> {
    command.stdin(Stdio::null()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command.spawn().map_err(io("start the child"))?;
    let mut pipe = child.stderr.take().expect("piped stderr");
    let (send, read) = kovan_channel::unbounded();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        send.send(pipe.read_to_end(&mut text).map(|_| text));
    });
    let deadline = Instant::now() + DEADLINE;
    let stderr = read.recv_deadline(deadline);
    let status = wait_exit(&mut child, deadline).map_err(io("wait for the child"))?;
    let (RecvDeadline::Msg(stderr), Some(status)) = (stderr, status) else {
        kill_process_tree(&mut child);
        panic!("{program} did not end within {DEADLINE:?}");
    };
    let stderr = stderr.map_err(io("read the child's stderr"))?;
    Ok((status, String::from_utf8_lossy(&stderr).into_owned()))
}

fn unpack(archive: &Path, root: &Path) -> std::io::Result<()> {
    let archive = std::fs::File::open(archive)?;
    tar::Archive::new(zstd::stream::read::Decoder::new(archive)?).unpack(root)
}

/// Every file and directory under `root`, by its path there, a file with its
/// bytes.
fn files(root: &Path) -> std::io::Result<BTreeMap<PathBuf, Option<Vec<u8>>>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .expect("an entry is under the root")
                .to_path_buf();
            let bytes = match entry.file_type()?.is_dir() {
                true => {
                    pending.push(path);
                    None
                }
                false => Some(std::fs::read(path)?),
            };
            found.insert(relative, bytes);
        }
    }
    Ok(found)
}

/// What differs between two [`files`] of one root, each by name.
fn changes(
    before: &BTreeMap<PathBuf, Option<Vec<u8>>>,
    after: &BTreeMap<PathBuf, Option<Vec<u8>>>,
) -> Vec<String> {
    let changed = before.iter().filter_map(|(path, bytes)| {
        let change = match after.get(path) {
            None => "removed",
            Some(now) if now != bytes => "changed",
            Some(_) => return None,
        };
        Some(format!("{} {change}", path.display()))
    });
    let added = after
        .keys()
        .filter(|path| !before.contains_key(*path))
        .map(|path| format!("{} added", path.display()));
    changed.chain(added).collect()
}

fn names(directory: &Path) -> std::io::Result<BTreeSet<OsString>> {
    std::fs::read_dir(directory)?
        .map(|entry| Ok(entry?.file_name()))
        .collect()
}

/// A symlink to `root`'s `data` directory, alone in a new directory under
/// `under`.
fn data_link(root: &Path, under: &Path) -> std::io::Result<(tempfile::TempDir, PathBuf)> {
    let directory = tempfile::Builder::new().prefix("link-").tempdir_in(under)?;
    let link = directory.path().join("data");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("data"), &link)?;
    Ok((directory, link))
}
