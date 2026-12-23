//! Document access decided by acp.rs's evaluator (`acp_rs::eval`) over the
//! view of a policy's relationship log, under the model
//! `acp_rs::defra::model` builds from the revisions in force.
//!
//! The judge writes the view (`crate::zanzibar::store::ViewEntries`); a check
//! steps an [`Evaluation`] and answers each read it asks for from the view,
//! in the transaction or snapshot whose rows the decision is about.

mod keys;
mod models;
mod reads;
mod subject;

use acp_rs::domain::{Actor, Object, RelationName};
use acp_rs::eval::{Evaluation, Limits, Step};
use acp_rs::policy::Compiled;

pub(crate) use keys::{grant_key, grants_prefix, model_key, models_prefix, text_key};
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
    let reads = reads::ViewReads { store, policy_id };
    let permission = RelationName::new(permission);
    let mut evaluation = Evaluation::check(compiled, limits, object, &permission, actor);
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
