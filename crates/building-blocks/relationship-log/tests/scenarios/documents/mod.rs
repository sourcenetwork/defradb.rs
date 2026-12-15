//! A document's blocks judged against the log: the instances
//! `alloy/doc_tiers.als` shows (DT9 to DT12), its "expect none" commands
//! (DT1 to DT8, DT13) as properties over generated cases, and a log grown
//! one operation at a time judging as the same log built at once.

mod grown;
mod instances;
mod policy;
mod properties;
mod spec;

use relationship_log::{
    Context, DocBlock, Document, DocumentJudgement, Log, LogState, Operation, Outcome, Verdict,
};

use crate::common::T;

pub const DOC: &str = "D";
pub const COLLECTION: &str = "C";

pub fn block(id: &str, author: &str, parents: &[&str], pin: &[&str]) -> DocBlock<T> {
    DocBlock {
        id: id.to_owned(),
        author: author.to_owned(),
        parents: parents.iter().map(|p| (*p).to_owned()).collect(),
        pin: pin.iter().map(|p| (*p).to_owned()).collect(),
        delete: false,
    }
}

/// The judgement of `blocks` against `ops`, the same whatever order either
/// is given in.
pub fn judge(
    ops: &[Operation<T>],
    context: &Context<T>,
    blocks: &[DocBlock<T>],
) -> DocumentJudgement<T> {
    let state =
        LogState::new(Log::new(ops.to_vec()).expect("log"), context.clone()).expect("state");
    let document = Document {
        object: DOC.to_owned(),
        blocks: blocks.to_vec(),
    };
    let judged = state.judge_document(&document).expect("judgement");
    let mut reversed = document.clone();
    reversed.blocks.reverse();
    for one in &mut reversed.blocks {
        one.parents.reverse();
        one.pin.reverse();
    }
    let mut ops = ops.to_vec();
    ops.reverse();
    let again = LogState::new(Log::new(ops).expect("log"), context.clone())
        .expect("state")
        .judge_document(&reversed)
        .expect("judgement");
    assert_eq!(judged, again, "the judgement depends on input order");
    judged
}

pub fn stored(valid: bool, stamp: bool) -> Outcome<T> {
    Outcome::Stored(Verdict { valid, stamp })
}

pub fn outcome<'j>(judged: &'j DocumentJudgement<T>, id: &str) -> &'j Outcome<T> {
    judged.blocks.get(id).expect("judged")
}
