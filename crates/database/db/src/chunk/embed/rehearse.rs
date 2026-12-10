//! Fetching the keys and signatures a page's updates need, before their
//! transaction, by building them on a snapshot first.

use query::prepared::PreparedInputRequest;
use storage::corekv::Store;

use super::error::{Error, Result};
use super::plan::Plan;
use super::update::{build, Unbuilt};
use crate::database::DB;
use crate::write::prepare::resolve_inputs;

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

/// Fetches what the page's updates need, a wave at a time. A chunk whose key
/// or signature fails stays owed; the others go on.
pub(super) async fn rehearse<S>(db: &DB<S>, plan: &mut Plan) -> Result<()>
where
    S: Store + 'static,
{
    if !may_need_inputs(plan) {
        return Ok(());
    }
    loop {
        let missing = missing(db, plan).await?;
        let Some((_, first)) = missing.first() else {
            return Ok(());
        };
        let host = &plan.host;
        let wave = host
            .memo
            .answer_wave(first, |wave| {
                resolve_inputs(db, &host.context, Some(&host.memo), wave)
            })
            .await;
        if wave.is_ok() {
            continue;
        }
        // Some input of the wave failed: each is asked for on its own to see whose.
        let (memo, context) = (&plan.host.memo, &plan.host.context);
        let asked = missing.iter().map(|(item, request)| async move {
            if memo.get(request).is_some() {
                return None;
            }
            match resolve_inputs(db, context, Some(memo), vec![request.clone()]).await {
                Ok(answers) => {
                    for answer in answers {
                        memo.insert(request.clone(), answer);
                    }
                    None
                }
                Err(error) => Some((*item, error.to_string())),
            }
        });
        let failed = futures::future::join_all(asked).await;
        let failed: Vec<(u64, String)> = failed.into_iter().flatten().collect();
        for (item, why) in failed {
            plan.give_up(item, why);
        }
    }
}

/// The chunks whose update lacks an input, each with the first it lacks.
async fn missing<S>(db: &DB<S>, plan: &Plan) -> Result<Vec<(u64, PreparedInputRequest)>>
where
    S: Store + 'static,
{
    let Some(collection) = db.get_collection(&plan.name)? else {
        return Ok(Vec::new());
    };
    let snapshot = db.new_txn(true).await?;
    let read = async {
        let datastore = snapshot.datastore()?;
        let systemstore = snapshot.systemstore()?;
        let mut missing = Vec::new();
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
                    missing.push((*item, request));
                }
                Err(Unbuilt::Page(error)) => return Err(error),
                // The write-back reports it.
                Err(Unbuilt::Chunk(_)) | Ok(_) => {}
            }
        }
        Ok::<_, Error>(missing)
    };
    let read = read.await;
    let _ = snapshot.discard();
    read
}
