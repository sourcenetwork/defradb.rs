//! Several registrations of one owner sent as one list.
//!
//! The list goes under one bearer token for the owner, as vera.rs's
//! `bearerPolicyCmds`, at most [`MAX_REGISTRATIONS_PER_REQUEST`] at a time:
//! vera.rs authorizes it once and applies its commands in order, all or none.
//! A list vera.rs refuses applied nothing, and its registrations are sent
//! again one at a time, first to last, so each is answered as it would be
//! alone and the first refused one is named. A provider that takes no list
//! is sent them one at a time as well. A list whose answer is lost is not
//! sent again from here: the caller keeps what is owed, and asks the
//! provider what it holds before it sends anything again
//! (`proofs/tla/RegistrationBatch.tla`).

use acp::{
    AcpObject, AppAttemptId, RegistrationFailure, VeraRegistrationReceipt, ViewRegistrationAnswer,
    ViewRegistrationAttempt, ViewRegistrationDispatch, ViewRegistrationHandoff,
    ViewRegistrationPermit,
};
use identity::Did;

use super::{provider_err, registration_err, VeraDocumentACP};
use crate::provider::{ProviderError, MAX_REGISTRATIONS_PER_REQUEST};
use crate::{PolicyAction, PolicyCommand};

impl VeraDocumentACP {
    pub(super) async fn register_view_listed(
        &self,
        identity: &Did,
        objects: &[AcpObject<'_>],
    ) -> ViewRegistrationAnswer {
        self.register_view_attempts(identity, objects, &[], None)
            .await
            .0
    }

    pub(super) async fn register_view_attempts(
        &self,
        identity: &Did,
        objects: &[AcpObject<'_>],
        attempts: &[ViewRegistrationAttempt],
        dispatch: Option<&dyn ViewRegistrationDispatch>,
    ) -> (ViewRegistrationAnswer, Vec<ViewRegistrationHandoff>) {
        let mut answer = ViewRegistrationAnswer {
            result: Ok(()),
            created: Vec::new(),
            unattributed: Vec::new(),
            receipts: Vec::new(),
        };
        let mut handoffs = Vec::new();
        answer.result = self
            .register_view_batches(
                identity,
                objects,
                &mut answer,
                attempts,
                dispatch,
                &mut handoffs,
            )
            .await;
        (answer, handoffs)
    }

    async fn register_view_batches(
        &self,
        identity: &Did,
        objects: &[AcpObject<'_>],
        answer: &mut ViewRegistrationAnswer,
        attempts: &[ViewRegistrationAttempt],
        dispatch: Option<&dyn ViewRegistrationDispatch>,
        handoffs: &mut Vec<ViewRegistrationHandoff>,
    ) -> acp::Result<()> {
        if objects.is_empty() {
            return Ok(());
        }
        let token = self
            .create_bearer_token(identity.as_str())
            .await
            .map_err(|error| RegistrationFailure::new(0, error))?;
        for (chunk, listed) in objects.chunks(MAX_REGISTRATIONS_PER_REQUEST).enumerate() {
            let offset = chunk * MAX_REGISTRATIONS_PER_REQUEST;
            if listed.len() > 1
                && listed.iter().all(|object| {
                    self.admit_for(identity.as_str(), &token, &command(object))
                        .is_ok()
                })
            {
                let permit = self
                    .release_attempt(attempts, dispatch, offset, listed.len())
                    .await?;
                match self.send_view_batch(&token, listed, permit, handoffs).await {
                    Ok(receipt) => {
                        record_receipt(answer, offset..offset + listed.len(), receipt);
                        continue;
                    }
                    Err(error @ ProviderError::Unavailable(_)) => {
                        answer.unattributed.extend(offset..offset + listed.len());
                        return Err(RegistrationFailure::new(offset, provider_err(error)).into());
                    }
                    Err(_) => {}
                }
            }
            for (index, object) in listed.iter().enumerate() {
                let index = offset + index;
                let token = if objects.len() == 1 {
                    token.clone()
                } else {
                    self.create_bearer_token(identity.as_str())
                        .await
                        .map_err(|error| RegistrationFailure::new(index, error))?
                };
                self.admit_for(identity.as_str(), &token, &command(object))
                    .map_err(|error| RegistrationFailure::new(index, error))?;
                let permit = self.release_attempt(attempts, dispatch, index, 1).await?;
                match self
                    .send_view_batch(&token, std::slice::from_ref(object), permit, handoffs)
                    .await
                {
                    Ok(receipt) => record_receipt(answer, index..index + 1, receipt),
                    Err(error) => {
                        if matches!(error, ProviderError::Unavailable(_)) {
                            answer.unattributed.push(index);
                        }
                        return Err(RegistrationFailure::new(
                            index,
                            registration_err(object.object_id, error),
                        )
                        .into());
                    }
                }
            }
        }
        Ok(())
    }

    async fn release_attempt(
        &self,
        attempts: &[ViewRegistrationAttempt],
        dispatch: Option<&dyn ViewRegistrationDispatch>,
        start: usize,
        len: usize,
    ) -> acp::Result<Option<ViewRegistrationPermit>> {
        let Some(attempt) = attempt_for(attempts, start, len)? else {
            if dispatch.is_some() && self.provider.binds_view_registrations() {
                return Err(RegistrationFailure::new(
                    start,
                    acp::Error::Storage("a bound view registration has no planned attempt".into()),
                )
                .into());
            }
            return Ok(None);
        };
        let (Some(dispatch), Some(journal)) = (dispatch, self.provider.view_journal_id()) else {
            return Err(RegistrationFailure::new(
                start,
                acp::Error::Storage(
                    "a bound view registration has no dispatch checkpoint or journal".into(),
                ),
            )
            .into());
        };
        let permit = dispatch
            .release(attempt, journal)
            .await
            .map_err(|error| RegistrationFailure::new(start, error))?;
        if permit.attempt != attempt || permit.journal != journal {
            return Err(RegistrationFailure::new(
                start,
                acp::Error::ViewRegistrationDispatchClosed,
            )
            .into());
        }
        Ok(Some(permit))
    }

    async fn send_view_batch(
        &self,
        token: &str,
        objects: &[AcpObject<'_>],
        permit: Option<ViewRegistrationPermit>,
        handoffs: &mut Vec<ViewRegistrationHandoff>,
    ) -> crate::Result<Option<VeraRegistrationReceipt>> {
        let owned: Vec<_> = objects
            .iter()
            .map(|object| {
                (
                    [object.policy_id, object.resource, object.object_id].map(str::to_owned),
                    object.relationships.to_vec(),
                )
            })
            .collect();
        let token = token.to_owned();
        let (result, handoff) = self
            .remote(move |provider| async move {
                let refs: Vec<_> = owned
                    .iter()
                    .map(
                        |([policy_id, resource, object_id], relationships)| AcpObject {
                            policy_id,
                            resource,
                            object_id,
                            relationships,
                        },
                    )
                    .collect();
                Ok(match permit {
                    Some(permit) => {
                        let (result, handoff) = provider
                            .register_bound_view_objects(&token, &refs, permit)
                            .await;
                        (
                            result.map(|()| {
                                handoff
                                    .filter(|handoff| handoff.created)
                                    .map(|handoff| handoff.receipt)
                            }),
                            handoff,
                        )
                    }
                    None => (provider.register_view_objects(&token, &refs).await, None),
                })
            })
            .await?;
        handoffs.extend(handoff);
        result
    }

    /// Register `objects` to `identity` in order, as lists where the token
    /// the node acts for `identity` with covers every one of them.
    pub(super) async fn register_listed(
        &self,
        identity: &Did,
        objects: &[AcpObject<'_>],
    ) -> Result<(), RegistrationFailure> {
        if objects.len() < 2 {
            return self.register_one_by_one(identity, objects, 0).await;
        }
        let bearer_token = self
            .create_bearer_token(identity.as_str())
            .await
            .map_err(|error| RegistrationFailure::new(0, error))?;
        // A delegation bound to one request names one command: a list it
        // cannot cover goes one registration at a time, each admitted alone.
        let covered = objects.iter().all(|object| {
            self.admit_for(identity.as_str(), &bearer_token, &command(object))
                .is_ok()
        });
        if !covered {
            return self.register_one_by_one(identity, objects, 0).await;
        }
        for (chunk, listed) in objects.chunks(MAX_REGISTRATIONS_PER_REQUEST).enumerate() {
            let offset = chunk * MAX_REGISTRATIONS_PER_REQUEST;
            let owned: Vec<([String; 3], Vec<acp::DerivedRelationship>)> = listed
                .iter()
                .map(|object| {
                    (
                        [object.policy_id, object.resource, object.object_id].map(str::to_owned),
                        object.relationships.to_vec(),
                    )
                })
                .collect();
            let token = bearer_token.clone();
            let sent = self
                .remote(move |provider| async move {
                    let refs: Vec<AcpObject<'_>> = owned
                        .iter()
                        .map(
                            |([policy_id, resource, object_id], relationships)| AcpObject {
                                policy_id,
                                resource,
                                object_id,
                                relationships,
                            },
                        )
                        .collect();
                    provider.register_objects(&token, &refs).await
                })
                .await;
            match sent {
                Ok(()) => {}
                Err(error @ ProviderError::Unavailable(_)) => {
                    return Err(RegistrationFailure::new(offset, provider_err(error)));
                }
                Err(_) => self.register_one_by_one(identity, listed, offset).await?,
            }
        }
        Ok(())
    }

    /// Register `objects` one request each, stopping at the first that
    /// fails; `offset` is where they start in the caller's list.
    async fn register_one_by_one(
        &self,
        identity: &Did,
        objects: &[AcpObject<'_>],
        offset: usize,
    ) -> Result<(), RegistrationFailure> {
        for (index, object) in objects.iter().enumerate() {
            acp::DocumentACP::register_doc_object(
                self,
                identity,
                object.policy_id,
                object.resource,
                object.object_id,
                object.relationships,
            )
            .await
            .map_err(|error| RegistrationFailure::new(offset + index, error))?;
        }
        Ok(())
    }
}

fn attempt_for(
    attempts: &[ViewRegistrationAttempt],
    start: usize,
    len: usize,
) -> acp::Result<Option<AppAttemptId>> {
    if attempts.is_empty() {
        return Ok(None);
    }
    attempts
        .iter()
        .find(|attempt| attempt.start == start && attempt.len == len)
        .map(|attempt| Some(attempt.id))
        .ok_or_else(|| {
            RegistrationFailure::new(
                start,
                acp::Error::Storage(
                    "view registration has no durable attempt for its object group".into(),
                ),
            )
            .into()
        })
}

fn record_receipt(
    answer: &mut ViewRegistrationAnswer,
    indices: std::ops::Range<usize>,
    receipt: Option<VeraRegistrationReceipt>,
) {
    if let Some(receipt) = receipt {
        answer.created.extend(indices.clone());
        answer
            .receipts
            .extend(indices.map(|index| (index, receipt)));
    } else {
        answer.unattributed.extend(indices);
    }
}

fn command<'a>(object: &AcpObject<'a>) -> PolicyCommand<'a> {
    PolicyCommand {
        policy_id: object.policy_id,
        resource: object.resource,
        object_id: object.object_id,
        action: PolicyAction::register(object.relationships),
    }
}
