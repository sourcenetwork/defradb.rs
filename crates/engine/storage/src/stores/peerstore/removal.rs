use super::*;

impl RetryAttemptFn for RemoveReplicatorAttempt {
    fn run<'a>(&'a mut self, txn: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let mut io = txn.begin_attempt_io()?;
            let incarnation_key = ReplicatorIncarnationKey::new(&self.peer_id).bytes();
            // A full removal replaces the marker it finds, so an unreadable
            // one cannot keep the peer's row alive: it names no owner to order
            // against and the new incarnation is written. A partial rewrite
            // keeps the marker it read, so a malformed one is still refused
            // rather than overwritten with a value it never held.
            let marker = io.get(&incarnation_key).await?;
            let has_marker = marker.is_some();
            let current_incarnation = match marker {
                Some(bytes) => match decode_retry_marker_generation(&bytes) {
                    Some(incarnation) => incarnation,
                    None if self.remove_all => {
                        tracing::warn!(
                            peer_id = %self.peer_id,
                            "replacing an unreadable replicator incarnation on full removal"
                        );
                        0
                    }
                    None => {
                        txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                        return Err(
                            crate::corekv::Error::Other("invalid peer incarnation".into()).into(),
                        );
                    }
                },
                None => 0,
            };
            if current_incarnation > self.incarnation {
                txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                return Ok(Box::new(RemoveReplicatorDecision::Reallocate)
                    as crate::corekv::RetryAttemptValue);
            }

            let replicator_key = ReplicatorKey::new(&self.peer_id).bytes();
            if self.remove_all {
                let removed = io.get(&replicator_key).await?;
                delete_replicator_state(io.as_mut(), &self.peer_id).await?;
                // A peer that never had a replicator gets no incarnation of
                // its own: nothing older can be fenced, and a key per removed
                // stranger would grow without a bound.
                if removed.is_none() && !has_marker {
                    txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                    return Ok(Box::new(RemoveReplicatorDecision::Done(ReplicatorRemoval {
                        incarnation: 0,
                        bytes: None,
                        removed: None,
                    })) as crate::corekv::RetryAttemptValue);
                }
                io.delete(&replicator_key).await?;
                io.set(
                    &incarnation_key,
                    &encode_retry_marker_generation(self.incarnation),
                )
                .await?;
                txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                return Ok(Box::new(RemoveReplicatorDecision::Done(ReplicatorRemoval {
                    incarnation: self.incarnation,
                    bytes: None,
                    removed,
                })) as crate::corekv::RetryAttemptValue);
            }

            let Some(current_replicator) = io.get(&replicator_key).await? else {
                txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                return Ok(Box::new(RemoveReplicatorDecision::Done(ReplicatorRemoval {
                    incarnation: current_incarnation,
                    bytes: None,
                    removed: None,
                })) as crate::corekv::RetryAttemptValue);
            };
            let rewrite = (self.rewrite)(&current_replicator);
            let updated = match rewrite {
                Ok(ReplicatorRemoveRewriteOutcome::Replace(updated)) => updated,
                Ok(ReplicatorRemoveRewriteOutcome::Unchanged) => {
                    txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                    return Ok(Box::new(RemoveReplicatorDecision::Done(ReplicatorRemoval {
                        incarnation: current_incarnation,
                        bytes: Some(current_replicator),
                        removed: None,
                    })) as crate::corekv::RetryAttemptValue);
                }
                Ok(ReplicatorRemoveRewriteOutcome::Delete) => {
                    io.delete(&replicator_key).await?;
                    delete_replicator_state(io.as_mut(), &self.peer_id).await?;
                    io.set(
                        &incarnation_key,
                        &encode_retry_marker_generation(self.incarnation),
                    )
                    .await?;
                    txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                    return Ok(Box::new(RemoveReplicatorDecision::Done(ReplicatorRemoval {
                        incarnation: self.incarnation,
                        bytes: None,
                        removed: Some(current_replicator),
                    })) as crate::corekv::RetryAttemptValue);
                }
                Err(error) => {
                    txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
                    return Err(error.into());
                }
            };
            io.set(&replicator_key, &updated).await?;
            io.set(
                &incarnation_key,
                &encode_retry_marker_generation(self.incarnation),
            )
            .await?;
            txn.finish_attempt_io(io, crate::corekv::TxnCallbacks::default())?;
            Ok(Box::new(RemoveReplicatorDecision::Done(ReplicatorRemoval {
                incarnation: self.incarnation,
                bytes: Some(Bytes::from(updated)),
                removed: None,
            })) as crate::corekv::RetryAttemptValue)
        })
    }
}
