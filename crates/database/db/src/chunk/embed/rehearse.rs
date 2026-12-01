//! Fetching the keys and signatures a page's updates need, before their
//! transaction, by building them on a snapshot first.

use storage::corekv::Store;

use super::error::{Error, Result};
use super::plan::Plan;
use super::update::{build, Unbuilt};
use crate::database::DB;

/// Whether the updates of `plan` may need something from outside: a key from
/// the KMS for an encrypted chunk, or a remote signature.
fn may_need_inputs(plan: &Plan) -> bool {
    plan.host.kms.is_some()
        || plan
            .host
            .context
            .signing()
            .is_some_and(|signer| signer.remote_signer.is_some())
}

pub(super) async fn rehearse<S>(db: &DB<S>, plan: &mut Plan) -> Result<()>
where
    S: Store + 'static,
{
    if !may_need_inputs(plan) {
        return Ok(());
    }
    loop {
        let Some(miss) = first_miss(db, plan).await? else {
            return Ok(());
        };
        plan.host
            .memo
            .answer_wave(&miss, |wave| {
                crate::write::prepare::resolve_inputs(db, &plan.host.context, wave)
            })
            .await?;
    }
}

/// The first input some update lacks; the others are noted in the memo, so
/// one wave answers them all.
async fn first_miss<S>(
    db: &DB<S>,
    plan: &Plan,
) -> Result<Option<query::prepared::PreparedInputRequest>>
where
    S: Store + 'static,
{
    let Some(collection) = db.get_collection(&plan.name)? else {
        return Ok(None);
    };
    let snapshot = db.new_txn(true).await?;
    let read = async {
        let datastore = snapshot.datastore()?;
        let systemstore = snapshot.systemstore()?;
        let mut miss = None;
        for (item, waiting) in &plan.waiting {
            workers::yield_now().await;
            match build(
                &datastore,
                &systemstore,
                &collection,
                &plan.host,
                *item,
                waiting,
            )
            .await
            {
                Err(Unbuilt::Needs(request)) => {
                    plan.host.memo.want(request.clone());
                    miss.get_or_insert(request);
                }
                Err(Unbuilt::Page(error)) => return Err(error),
                // The write-back reports it.
                Err(Unbuilt::Chunk(_)) | Ok(_) => {}
            }
        }
        Ok::<_, Error>(miss)
    };
    let read = read.await;
    let _ = snapshot.discard();
    read
}
