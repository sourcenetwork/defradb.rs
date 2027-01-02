//! Per-frame write authorization for updates to protected documents.

use super::hook::CompositeFrame;
use super::*;

/// What the write check says about a frame it does not let through.
pub(crate) enum Refusal {
    /// The frame's outcome, as the hook gave it.
    Outcome(MergeOutcome),
    /// A signed frame the provider refused: it waits, parked by its
    /// document, for that document's relationships to change.
    Parked(MergeOutcome),
}

/// Where a change is judged, and for whom.
pub(crate) struct CheckScope {
    /// The merge transaction's access-control view, or `None` before it.
    pub(crate) view: Option<datastore::NamespaceView>,
    /// The change comes from a backup rather than from a peer.
    pub(crate) is_restore: bool,
}

/// What a held document's stored genesis says about an owner the provider does
/// not know.
enum HeldOwner {
    /// Nothing to register: the document is registered or not held here, or
    /// its genesis states that it has no owner.
    Settled,
    /// The genesis names nobody by a valid signature.
    Unsigned,
    /// The genesis's verified signer, who owns the document.
    Signer(identity::Did),
}

/// The refusal of a change to a document whose stored genesis is unsigned. A
/// backup may hold such documents, and their owners come at its end, so a
/// restore goes on to judge the change as one to a document without an owner.
fn unsigned_refusal(is_restore: bool) -> Option<MergeOutcome> {
    (!is_restore).then(|| MergeOutcome::rejected(MergeOutcome::UNSIGNED_UNDER_LOCAL_POLICY))
}

impl Refusal {
    pub(crate) fn into_outcome(self) -> MergeOutcome {
        match self {
            Self::Outcome(outcome) | Self::Parked(outcome) => outcome,
        }
    }
}

impl DbMergeHandler {
    /// Judge one composite by its own signature. Ancestors loaded from the
    /// blockstore and composites linked from a collection block arrive with
    /// the carrier's metadata, whose signer says nothing about this block.
    pub(crate) async fn check_protected_update(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        doc_id: &str,
        collection: &CollectionVersion,
        scope: CheckScope,
    ) -> std::result::Result<Option<Refusal>, MergeError> {
        if block.heads.as_deref().is_none_or(<[Cid]>::is_empty) {
            return Ok(None);
        }
        self.check_signed_update(cid, block, payload.status, doc_id, collection, scope)
            .await
    }

    /// Judge `block` by its own signature as a change with `status` to
    /// `doc_id` of `collection`. A peer's chunk is judged this way as an
    /// update to its parent.
    pub(crate) async fn check_signed_update(
        &self,
        cid: &Cid,
        block: &Block,
        status: u8,
        doc_id: &str,
        collection: &CollectionVersion,
        scope: CheckScope,
    ) -> std::result::Result<Option<Refusal>, MergeError> {
        let CheckScope { view, is_restore } = scope;
        let Some(hook) = self.composite_merge_hook() else {
            return Ok(None);
        };
        if view.is_none() && hook.supports_transactions() {
            // Local authorization is evaluated below in the mutation snapshot.
            return Ok(None);
        }
        if collection.policy.is_none() || !hook.guards_protected_updates() {
            return Ok(None);
        }
        if let Some(view) = &view {
            if let Some(refused) = self
                .register_held_owner(doc_id, collection, view, is_restore)
                .await?
            {
                return Ok(Some(Refusal::Outcome(refused)));
            }
        }
        let scoped = view.and_then(|view| hook.bind_transaction(view));
        let hook = scoped.as_ref().unwrap_or(hook);

        let signer = frame_signer(
            cid,
            self.verify_block_signature_merge(cid, block, &[]).await,
        );
        let outcome = hook
            .on_protected_update(
                doc_id,
                collection,
                CompositeFrame {
                    is_genesis: false,
                    status,
                    signer: signer.as_ref(),
                },
            )
            .await?;
        // A frame that names nobody names nobody a grant could ever cover:
        // its refusal is final. The hook judged the same `signer`.
        Ok(outcome.map(|outcome| match outcome {
            MergeOutcome::Rejected { reason }
                if signer.is_some() && hook.parks_refusals(collection) =>
            {
                Refusal::Parked(MergeOutcome::retryable_skip(format!("parked: {reason}")))
            }
            outcome => Refusal::Outcome(outcome),
        }))
    }

    /// A Local ACP receiver can hold a signed protected replica that predates
    /// owner registration, or was restored before its relationships. Before a
    /// later root frame is judged, register the owner its stored genesis names,
    /// in its own transaction so a refusal of the frame cannot roll the
    /// registration back. Frames another block carries, and a chunk's parent,
    /// are covered inside the merge transaction by
    /// [`Self::register_held_owner`].
    pub(crate) async fn recover_local_owner_before_update(
        &self,
        block: &Block,
        doc_id: &str,
        collection_id: Option<&str>,
        is_restore: bool,
    ) -> std::result::Result<Option<MergeOutcome>, MergeError> {
        if !self
            .composite_merge_hook()
            .is_some_and(|hook| hook.guards_protected_updates())
        {
            return Ok(None);
        }
        if block.heads.as_deref().is_none_or(<[Cid]>::is_empty) {
            return Ok(None);
        }
        let CrdtDelta::Composite(payload) = &block.delta else {
            return Ok(None);
        };
        let Some(collection) = self
            .block_collection(&payload.collection_version_id, collection_id)
            .await?
        else {
            return Ok(None);
        };
        let collection = collection.schema();
        let Some((provider, policy)) = self.registers_locally(collection, doc_id) else {
            return Ok(None);
        };

        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let view = txn.acpstore().map_err(MergeError::Database)?;
        let owner = match provider.bind_read_transaction(view.clone()) {
            Some(reader) => {
                self.unregistered_owner(&*reader, policy, doc_id, &view)
                    .await?
            }
            None => HeldOwner::Settled,
        };
        drop(view);
        txn.discard().map_err(MergeError::Database)?;
        let signer = match owner {
            HeldOwner::Settled => return Ok(None),
            HeldOwner::Unsigned => return Ok(unsigned_refusal(is_restore)),
            HeldOwner::Signer(signer) => signer,
        };

        let policy_id = policy.id.clone();
        let resource = policy.resource_name.clone();
        let doc_id = doc_id.to_owned();
        self.db
            .transact_db(move |txn| {
                let provider = Arc::clone(&provider);
                let signer = signer.clone();
                let (policy_id, resource, doc_id) =
                    (policy_id.clone(), resource.clone(), doc_id.clone());
                Box::pin(async move {
                    let Some(scoped) = provider.bind_transaction(txn.acpstore()?) else {
                        return Ok(());
                    };
                    if scoped
                        .document_registration(&policy_id, &resource, &doc_id)
                        .await
                        .map_err(crate::Error::DocumentAcp)?
                        != acp::DocumentRegistration::Public
                    {
                        return Ok(());
                    }
                    super::genesis_access::register_signed_genesis(
                        &*scoped, &signer, &policy_id, &resource, &doc_id, None,
                    )
                    .await
                })
            })
            .await
            .map_err(MergeError::Database)?;
        Ok(None)
    }

    /// Inside the merge transaction, register the owner a held but
    /// unregistered document's stored genesis names, so the change about to
    /// be judged never finds the document public for want of it. Returns the
    /// refusal when the stored genesis is unsigned.
    async fn register_held_owner(
        &self,
        doc_id: &str,
        collection: &CollectionVersion,
        view: &datastore::NamespaceView,
        is_restore: bool,
    ) -> std::result::Result<Option<MergeOutcome>, MergeError> {
        let Some((provider, policy)) = self.registers_locally(collection, doc_id) else {
            return Ok(None);
        };
        let Some(scoped) = provider.bind_transaction(view.clone()) else {
            return Ok(None);
        };
        match self
            .unregistered_owner(&*scoped, policy, doc_id, view)
            .await?
        {
            HeldOwner::Settled => Ok(None),
            HeldOwner::Unsigned => Ok(unsigned_refusal(is_restore)),
            HeldOwner::Signer(signer) => {
                super::genesis_access::register_signed_genesis(
                    &*scoped,
                    &signer,
                    &policy.id,
                    &policy.resource_name,
                    doc_id,
                    None,
                )
                .await
                .map_err(MergeError::SignedGenesisRegistration)?;
                Ok(None)
            }
        }
    }

    /// The provider that registers `doc_id` in this node's own transactions,
    /// with the policy it registers it under. A `@branchable` collection's own
    /// object is not a document with a genesis.
    fn registers_locally<'collection>(
        &self,
        collection: &'collection CollectionVersion,
        doc_id: &str,
    ) -> Option<(
        Arc<dyn acp::DocumentACP>,
        &'collection schema::PolicyDescription,
    )> {
        let provider = self.db.document_acp()?;
        let policy = collection.policy.as_ref()?;
        let own_object = collection.is_branchable && collection.collection_id == doc_id;
        (provider.supports_transactions() && !provider.is_foreign_policy(&policy.id) && !own_object)
            .then(|| (Arc::clone(provider), policy))
    }

    /// What the stored genesis of `doc_id` says about its owner, read only
    /// while the provider holds no registration for the document.
    async fn unregistered_owner(
        &self,
        acp: &dyn acp::DocumentACP,
        policy: &schema::PolicyDescription,
        doc_id: &str,
        view: &datastore::NamespaceView,
    ) -> std::result::Result<HeldOwner, MergeError> {
        let registration = acp
            .document_registration(&policy.id, &policy.resource_name, doc_id)
            .await
            .map_err(|error| {
                MergeError::MergeFailed(format!("ACP registration lookup failed: {error}"))
            })?;
        if registration != acp::DocumentRegistration::Public {
            return Ok(HeldOwner::Settled);
        }
        let Some((cid, genesis)) = self.stored_genesis(doc_id, view).await? else {
            return Ok(HeldOwner::Settled);
        };
        if genesis.states_no_owner() {
            return Ok(HeldOwner::Settled);
        }
        let Some(signature) = &genesis.signature else {
            return Ok(HeldOwner::Unsigned);
        };
        // A signature block this node cannot read says nothing about the
        // signer: the change is tried again, never refused for good.
        let signature = self
            .blockstore
            .get(signature)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
            .ok_or_else(|| {
                MergeError::Storage(format!("signature block of genesis {cid} not found"))
            })?;
        let verified = verify_signature_data(&cid, &genesis, &signature).map(Some);
        Ok(frame_signer(&cid, verified).map_or(HeldOwner::Unsigned, HeldOwner::Signer))
    }

    /// The stored genesis reached through `doc_id`'s current composite head.
    /// The walk merges nothing, so the merge depth limit does not apply.
    async fn stored_genesis(
        &self,
        doc_id: &str,
        view: &datastore::NamespaceView,
    ) -> std::result::Result<Option<(Cid, Block)>, MergeError> {
        let systemstore = view.sibling(storage::namespace::Namespace::Systemstore);
        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id)
            .await
            .map_err(MergeError::Database)?
        else {
            return Ok(None);
        };
        let headstore = view.sibling(storage::namespace::Namespace::Headstore);
        let prefix =
            storage::keys::headstore::HeadstoreDocKey::field_prefix(doc_ref.doc_short_id, "C");
        let prefix_len = prefix.len();
        let mut iter = crate::block::heads::document::iterator(
            &headstore,
            storage::corekv::IterOptions::new().with_prefix(prefix),
        )
        .await
        .map_err(|error| MergeError::Storage(error.to_string()))?;
        let mut cid = None;
        while let Some(pair) = iter
            .next()
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
        {
            let Ok(cid_str) = std::str::from_utf8(&pair.key[prefix_len..]) else {
                continue;
            };
            if let Ok(head) = Cid::try_from(cid_str) {
                cid = Some(head);
                break;
            }
        }
        iter.close()
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?;
        let Some(mut current) = cid else {
            return Ok(None);
        };
        let mut remaining = 128;
        loop {
            if remaining == 0 {
                workers::yield_now().await;
                remaining = 128;
            }
            remaining -= 1;
            let block = self.cached_block(&current).await?;
            match block.heads.as_deref().and_then(<[Cid]>::first) {
                Some(parent) => current = *parent,
                None => return Ok(Some((current, block))),
            }
        }
    }
}

/// Whom a frame is judged as signed by: the DID its own signature names.
/// A signature that fails to verify, or that names something other than a
/// DID, names nobody, so the frame is judged as unsigned and its refusal is
/// final; the root's own verification failure is already refused at
/// dispatch.
fn frame_signer(
    cid: &Cid,
    verified: std::result::Result<Option<String>, MergeError>,
) -> Option<identity::Did> {
    match verified {
        Ok(Some(signer)) => identity::Did::new(signer)
            .inspect_err(|error| tracing::debug!(%cid, %error, "Composite signer is not a DID"))
            .ok(),
        Ok(None) => None,
        Err(error) => {
            tracing::debug!(%cid, %error, "Composite signature did not verify");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cid() -> Cid {
        Cid::default()
    }

    /// A verified signer that is not a DID names nobody, as an unsigned
    /// frame does, so its refusal is final rather than parked.
    #[test]
    fn a_signer_that_is_not_a_did_is_judged_unsigned() {
        assert_eq!(frame_signer(&cid(), Ok(Some("not-a-did".into()))), None);
        assert_eq!(frame_signer(&cid(), Ok(None)), None);
        assert_eq!(
            frame_signer(
                &cid(),
                Err(MergeError::SignatureVerificationFailed {
                    cid: cid(),
                    reason: "bad".into(),
                })
            ),
            None
        );
        assert_eq!(
            frame_signer(&cid(), Ok(Some("did:key:z6Mkowner".into()))),
            Some(identity::Did::new("did:key:z6Mkowner").unwrap())
        );
    }
}
