//! Document access decided by acp.rs's evaluator (`acp_rs::eval`) over the
//! view of a policy's relationship log, under the model
//! `acp_rs::defra::model` builds from the revisions in force.
//!
//! The judge writes the view (`crate::zanzibar::store::ViewEntries`); a check
//! steps an [`Evaluation`] and answers each read it asks for from the view,
//! in the transaction or snapshot whose rows the decision is about.

pub mod document;
mod keys;
mod models;
mod reads;
mod subject;

use acp_rs::domain::{Actor, Object, RelationName};
use acp_rs::eval::{Evaluation, Limits, Step};
use acp_rs::policy::Compiled;

pub use keys::POLICY_RECORDS;
pub(crate) use keys::{
    grant_key, grants_prefix, home_key, homes_prefix, inert_key, inert_prefix, model_key,
    models_prefix, policy_record_key, text_key,
};
pub use models::ModelChoice;
pub(crate) use models::Models;
pub(crate) use subject::subject;
pub use subject::{actor, caller, ANONYMOUS};

use crate::error::Result;
use crate::zanzibar::store::TransactionZanzibarStore;

/// The limits of one document check: acp.rs's (`Limits::NON_CONSENSUS`). A
/// check is local to the node that answers it, so no other node has to
/// agree with its bounds.
pub const LIMITS: Limits = Limits::NON_CONSENSUS;

/// Whether `actor` holds `permission` (a permission or a relation) on
/// `object` under `compiled`, read from `store`'s view of `policy_id`.
///
/// # Errors
/// A failed read, or an evaluation without an answer
/// ([`crate::Error::Evaluation`]).
pub async fn holds(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    compiled: &Compiled,
    limits: Limits,
    object: &Object,
    permission: &str,
    actor: &Actor,
) -> Result<bool> {
    let permission = RelationName::new(permission);
    run(
        store,
        policy_id,
        Evaluation::check(compiled, limits, object, &permission, actor),
    )
    .await
}

/// Whether `actor` may grant and revoke `relation` on `object` under
/// `compiled`: owns it, or holds a relation that manages `relation`
/// (acp.rs's `check_management`).
///
/// # Errors
/// As [`holds`]; an evaluation error for a relation the resource lacks.
pub async fn manages(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    compiled: &Compiled,
    object: &Object,
    relation: &str,
    actor: &Actor,
) -> Result<bool> {
    let relation = RelationName::new(relation);
    run(
        store,
        policy_id,
        Evaluation::check_management(compiled, LIMITS, object, &relation, actor),
    )
    .await
}

async fn run(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    mut evaluation: Evaluation<'_, bool>,
) -> Result<bool> {
    let reads = reads::ViewReads { store, policy_id };
    loop {
        match evaluation.step() {
            Step::Done(result) => return Ok(result?),
            Step::Need(read) => {
                let answer = reads.answer(&read).await?;
                evaluation.answer(answer);
            }
        }
    }
}
