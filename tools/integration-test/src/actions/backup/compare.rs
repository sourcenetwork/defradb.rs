//! The `backup.compare` op: what a chain of backups holds against one full
//! backup of the same node, block by block
//! (`defra.backup.car.incremental.contents`, `defra.backup.car.compact`).

use std::path::PathBuf;

use car::{ArchiveReader, Event, ReaderOptions};
use cid::Cid;
use rapidhash::RapidHashSet;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// The `backup.compare` op: the body blocks of a chain, in order, against
/// another backup, answered with
/// `{"blocks": [n...], "overlap": n, "missingFromChain": [cid...], "chainOnly": [cid...]}`
/// — `overlap` the blocks a later file of the chain holds that an earlier one
/// does too, a resend, and the two lists the blocks of `against` the chain does
/// not hold and the blocks of the chain `against` does not hold.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareBackups {
    /// The chain by the names its files were kept under, full backup first.
    pub files: Vec<String>,
    /// The backup that holds everything the chain should, a full one.
    pub against: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for CompareBackups {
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
        let against = state.backups.path(&self.against, false)?;
        let chain = self
            .files
            .iter()
            .map(|file| state.backups.path(file, false))
            .collect::<crate::Result<Vec<_>>>()?;
        let mut blocks = Vec::with_capacity(chain.len());
        let mut held: RapidHashSet<Cid> = RapidHashSet::default();
        let mut overlap = 0usize;
        let mut chain_blocks: RapidHashSet<Cid> = RapidHashSet::default();
        for (position, path) in chain.iter().enumerate() {
            let cids = block_cids(path)?;
            if position > 0 {
                overlap += cids.iter().filter(|cid| held.contains(cid)).count();
            }
            held.extend(cids.iter().copied());
            chain_blocks.extend(cids.iter().copied());
            blocks.push(cids.len());
        }
        let full = block_cids(&against)?;
        let missing: Vec<String> = full
            .iter()
            .filter(|cid| !chain_blocks.contains(cid))
            .map(ToString::to_string)
            .collect();
        let extra: Vec<String> = chain_blocks
            .iter()
            .filter(|cid| !full.contains(cid))
            .map(ToString::to_string)
            .collect();
        Ok(json!({
            "blocks": blocks,
            "overlap": overlap,
            "missingFromChain": missing,
            "chainOnly": extra,
        }))
    }
}

impl Action for CompareBackups {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Comparing reads files on the test's own host, whichever client reaches the
/// node.
impl HttpRun for CompareBackups {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CliRun for CompareBackups {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Every body block the backup at `path` holds, in file order: the blocks after
/// the first document or collection entry, a file's prelude left out, since
/// every file carries its own.
fn block_cids(path: &PathBuf) -> crate::Result<Vec<Cid>> {
    let bytes =
        std::fs::read(path).map_err(|e| Failure::operation(format!("failed to open file: {e}")))?;
    let archive = |error: car::Error| Failure::operation(error.to_string());
    let mut reader = ArchiveReader::new(ReaderOptions::default()).map_err(archive)?;
    let mut cids = Vec::new();
    let mut body = false;
    let mut rest = bytes.as_slice();
    loop {
        let (now, later) = rest.split_at(reader.input_room().min(rest.len()));
        match now.is_empty() {
            true => reader.end(),
            false => reader.feed(now).map_err(archive)?,
        }
        while let Some(event) = reader.next_event().map_err(archive)? {
            match event {
                Event::Block { cid, .. } if body => cids.push(cid),
                Event::Record(car::Record::Doc(_) | car::Record::Coll(_)) => body = true,
                _ => {}
            }
        }
        if now.is_empty() {
            return Ok(cids);
        }
        rest = later;
    }
}
