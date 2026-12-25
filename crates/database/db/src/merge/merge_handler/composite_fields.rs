use super::composite::{CompositeMergeContext, CompositeMergeState};
use super::*;

/// The delta is boxed: a `CrdtDelta` carries a collection definition payload,
/// which dwarfs the other two variants.
enum EffectiveLinkedDelta {
    Delta(Box<CrdtDelta>),
    Skip(MergeOutcome),
    SkipField,
}

pub(super) fn indexes_field(collection: &Collection, field: &str) -> bool {
    let schema = collection.schema();
    schema
        .indexes
        .iter()
        .any(|index| index.fields.iter().any(|indexed| indexed.name == field))
        || schema
            .fulltext_indexes
            .iter()
            .any(|index| index.field_name == field)
}

impl DbMergeHandler {
    /// The DID this node holds a replicated document as, when a genesis asks
    /// whether the address it names is this node.
    ///
    /// The projector's DID at first, which the node gives it even when the
    /// node's key lives with a remote signer and it therefore keeps no raw
    /// identity for `DB::node_did`; after the host changes the node's
    /// identity, that identity's DID, or none once it is cleared.
    fn receiver_did(&self) -> Option<identity::Did> {
        self.db.genesis_receiver()
    }

    pub(crate) async fn process_linked_field_blocks(
        &self,
        datastore: &mut NamespaceView,
        headstore: &NamespaceView,
        context: &CompositeMergeContext<'_, '_>,
        state: &mut CompositeMergeState,
    ) -> std::result::Result<Option<MergeOutcome>, MergeError> {
        let Some(links) = &context.block.links else {
            return Ok(None);
        };

        if context.mode.is_standalone() {
            tracing::info!(
                cid = %context.cid,
                links_count = links.len(),
                "Processing linked blocks from Composite delta"
            );
        }

        // Load the prior value once (deleted-inclusive, so a delete+recreate cannot
        // change an immutable field) when the composite links any @immutable field.
        let immutable_fields: RapidHashSet<&str> = context
            .collection
            .as_ref()
            .map(|collection| {
                collection
                    .schema()
                    .fields
                    .iter()
                    // JSON fields encode numbers differently in the document store
                    // (json_to_cbor_value) than in the field block (ciborium), so a
                    // cross-encoding merge comparison would false-reject. The local
                    // write path compares same-representation values and still
                    // enforces immutability for JSON fields.
                    .filter(|field| {
                        field.immutable
                            && !field
                                .kind
                                .as_scalar()
                                .is_some_and(|kind| kind.base_kind() == ScalarKind::NillableJson)
                    })
                    .map(|field| field.name.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let immutable_baseline = if context.collection.as_ref().is_some_and(|_| {
            links.iter().any(|l| {
                l.name == IMMUTABLE_LINK_NAME || immutable_fields.contains(l.name.as_str())
            })
        }) {
            let doc_id = DocID::from_string(context.doc_id_str)
                .map_err(|e| MergeError::MergeFailed(format!("invalid doc_id: {e}")))?;
            context
                .collection
                .as_ref()
                .unwrap()
                .get_with_datastore_include_deleted(datastore, context.doc_short_id, &doc_id, false)
                .await
                .map_err(MergeError::Database)?
                .map(|(doc, _)| doc)
        } else {
            None
        };

        // Phase 1: decode/decrypt every linked field ONCE and validate @immutable
        // BEFORE persisting anything, so a rejected composite leaves no partial write.
        // One entry per link: an Immutable block carries several field deltas.
        let mut pending: Vec<(Cid, Vec<Cid>, Vec<CrdtDelta>)> = Vec::with_capacity(links.len());
        let mut filtered_fields = crate::replication_filter::FieldValues::default();
        for dag_link in links {
            let link_name = &dag_link.name;
            let link_cid = &dag_link.link;

            // A collection block that judged this link hands its bytes on, so
            // the merge reads exactly what was judged.
            let linked_block_data = match self.judged_field_blocks.get(link_cid).cloned() {
                Some(data) => data,
                None => match self.blockstore.get(link_cid).await {
                    Ok(Some(data)) => data,
                    Ok(None) => {
                        return Err(MergeError::Storage(format!(
                            "Linked block {} not found in blockstore",
                            link_cid
                        )));
                    }
                    Err(e) => return Err(MergeError::Storage(e.to_string())),
                },
            };
            let linked_block = Block::from_dag_cbor(&linked_block_data)
                .map_err(|e| MergeError::BlockDecode(e.to_string()))?;
            if linked_block.delta.priority() == u64::MAX {
                return Err(MergeError::UnadvanceablePriority);
            }
            crate::replication_filter::add_field_values(&mut filtered_fields, &linked_block);
            state.owned_field_cids.push(*link_cid);
            state.linked_signature_cids.extend(linked_block.signature);
            if let Some(encryption_cid) = &linked_block.encryption {
                state.linked_encryption_cids.push(*encryption_cid);
            }

            if let Some(heads) = &linked_block.heads {
                state
                    .field_block_heads
                    .insert(link_name.clone(), heads.clone());
            }

            let effective = match self
                .handle_encryption(context, &linked_block, &mut state.encrypted_policy_checked)
                .await?
            {
                EffectiveLinkedDelta::Delta(delta) => *delta,
                EffectiveLinkedDelta::Skip(outcome) => return Ok(Some(outcome)),
                EffectiveLinkedDelta::SkipField => continue,
            };

            // An Immutable block applies as the LWW field deltas it replaces.
            let deltas = match effective {
                // Accepted whatever the local schema says: an ungoverned
                // collection's `@immutable` flags are not part of its synced
                // definition, so a peer may hold the fields as mutable.
                CrdtDelta::Immutable(payload) => {
                    let is_genesis = context.block.heads.as_ref().is_none_or(Vec::is_empty)
                        && context.payload.priority == 1;
                    // Under doc-level encryption every field is encrypted, so
                    // the builders write no Immutable block for that genesis.
                    let encrypted =
                        linked_block.encryption.is_some() || context.block.encryption.is_some();
                    if !is_genesis || payload.priority != 1 || encrypted {
                        return Err(MergeError::ImmutableFieldChanged(
                            "an immutable block is valid only unencrypted on a genesis composite"
                                .to_string(),
                        ));
                    }
                    if link_name == IMMUTABLE_LINK_NAME
                        && payload.collection_version_id == context.payload.collection_version_id
                    {
                        let binding = context.collection.as_ref().and_then(|collection| {
                            collection
                                .schema()
                                .policy
                                .as_ref()
                                .map(|binding| (collection, binding))
                        });
                        state.genesis_reader = if let Some((collection, binding)) = binding {
                            let access = crate::document_projection::genesis_read_access(
                                datastore,
                                collection.name(),
                                &binding.id,
                                &binding.resource_name,
                            )
                            .map_err(MergeError::Database)?;
                            super::genesis_access::genesis_reader(
                                access,
                                |field: &str| {
                                    payload
                                        .fields
                                        .get(field)
                                        .filter(|_| immutable_fields.contains(field))
                                        .map(|data| &data[..])
                                },
                                self.receiver_did().as_ref(),
                            )
                        } else {
                            None
                        };
                    }
                    state
                        .immutable_block_fields
                        .insert(*link_cid, payload.fields.keys().cloned().collect());
                    payload.lww_deltas().map(CrdtDelta::Lww).collect()
                }
                other => vec![other],
            };
            for effective in &deltas {
                let field_name = effective
                    .field()
                    .map_or(link_name.as_str(), |delta| delta.field_name);
                if immutable_fields.contains(field_name) {
                    if let Some(baseline) = immutable_baseline.as_ref() {
                        Self::check_immutable_delta(
                            self.db.crdts(),
                            baseline,
                            field_name,
                            effective,
                        )?;
                    }
                }
            }
            pending.push((
                *link_cid,
                linked_block.heads.clone().unwrap_or_default(),
                deltas,
            ));
        }

        // The embedder's filter decides before anything of the commit is
        // stored. A refusal is final, so the head is not merged again. A
        // branchable collection's head commits many documents at once, so
        // its documents are not filtered one by one. A restored commit is
        // not replication, and the filter drops none of it
        // (`defra.backup.car.import.local`).
        let branchable = context
            .collection
            .as_ref()
            .is_some_and(|collection| collection.schema().is_branchable);
        if let Some(filter) = self
            .db
            .options()
            .replication_filter
            .as_ref()
            .filter(|_| !branchable && !context.metadata.is_restore)
        {
            let found;
            let collection = match context.collection.as_ref() {
                Some(collection) => Some(collection),
                None => {
                    found = context
                        .metadata
                        .collection_id
                        .and_then(|id| self.db.find_collection_by_id(id).ok().flatten());
                    found.as_ref()
                }
            };
            let collection_id = collection
                .map(|collection| collection.collection_id())
                .or(context.metadata.collection_id)
                .unwrap_or_default();
            let collection_name = collection
                .map(|collection| collection.name())
                .unwrap_or_default();
            // A refusal drops the whole document, so a commit after the
            // first finding no heads follows a refused one: the commits
            // before it merge first, and only a refusal leaves no heads.
            let follows_refusal = context.block.heads.is_some()
                && crate::block::heads::document::load(headstore, context.doc_short_id)
                    .await
                    .map_err(|e| {
                        let e = crate::error::storage_detail(&e);
                        MergeError::Storage(e.to_string())
                    })?
                    .live()
                    .next()
                    .is_none();
            if follows_refusal
                || !filter.allow_replication(
                    collection_id,
                    collection_name,
                    context.doc_id_str,
                    &filtered_fields,
                )
            {
                return Ok(Some(MergeOutcome::terminal_skip(
                    "refused by the replication filter",
                )));
            }
        }

        // Read the document before merging fields. Some merges save the new
        // value right away, and the index needs the old one to drop its entry.
        if let Some(collection) = context.collection.as_ref().filter(|collection| {
            pending.iter().any(|(_, _, deltas)| {
                deltas.iter().any(|effective| {
                    effective
                        .field()
                        .is_some_and(|delta| indexes_field(collection, delta.field_name))
                })
            })
        }) {
            let doc_id = DocID::from_string(context.doc_id_str)
                .map_err(|e| MergeError::MergeFailed(format!("invalid doc_id: {e}")))?;
            let before = state
                .reads
                .document(collection, datastore, context.doc_short_id, &doc_id)
                .await
                .map_err(MergeError::Database)?;
            state.indexed_before = Some(before);
        }

        // Phase 2: persist the decoded deltas.
        for (link_cid, parents, deltas) in pending {
            let mut parked = false;
            for effective in deltas {
                let Some(delta) = effective.field() else {
                    return Err(MergeError::UnsupportedDelta(format!(
                        "Unexpected delta type in linked block: {:?}",
                        std::mem::discriminant(&effective)
                    )));
                };
                let field_name = delta.field_name.to_owned();
                state
                    .field_block_priorities
                    .insert(link_cid, delta.priority);
                let result = self
                    .merge_field_delta_in_txn(
                        datastore,
                        headstore,
                        &link_cid,
                        &effective,
                        context.metadata.collection_id,
                        context.doc_id_str,
                        context.doc_short_id,
                        Some(&parents),
                        Some(context.metadata),
                        &mut state.reads,
                        false,
                    )
                    .await?;
                if let Some(crdt) = result.parked {
                    let collection = context
                        .collection
                        .as_ref()
                        .map(|collection| collection.collection_id())
                        .or(context.metadata.collection_id)
                        .unwrap_or(delta.collection_version_id);
                    self.park(
                        datastore,
                        crdt,
                        &link_cid,
                        super::parked::Place {
                            collection,
                            doc_id: context.doc_id_str,
                            doc_short_id: context.doc_short_id,
                            field: delta.field_name,
                            collection_id: context.metadata.collection_id,
                            priority: delta.priority,
                            encrypted: state.is_encrypted(context.block),
                            first_block: context
                                .block
                                .heads
                                .as_deref()
                                .is_none_or(<[Cid]>::is_empty),
                        },
                    )
                    .await?;
                    parked = true;
                    state.parked_fields = true;
                    continue;
                }
                match result.order {
                    Some(order) => {
                        state.field_priorities.insert(field_name.clone(), order);
                    }
                    // An operation is an operand on the stored value.
                    None => state.reads.wrote_field(
                        &field_name,
                        result.value.as_ref().filter(|_| result.op.is_none()),
                    ),
                }
                if result.applied {
                    state.any_field_applied = true;
                }
                if result.active_result {
                    state.active_result = true;
                }
                if result.lands_on.is_some() {
                    state.lands_on = result.lands_on;
                }
                if !result.superseded {
                    state.any_field_stands = true;
                }
                if let Some(op) = result.op {
                    state.field_ops.insert(field_name.clone(), op);
                }
                if let Some(value) = result.value {
                    state.field_values.insert(field_name, value);
                }
            }
            // A parked block's head is published when it merges.
            if !parked {
                state.linked_field_cids.push(link_cid);
            }
        }

        Ok(None)
    }

    /// Reject an incoming immutable-field delta that does not exactly preserve a
    /// prior value — a different value, or a tombstone/clear (empty payload) — so a
    /// crafted block cannot diverge the field store from the document store.
    ///
    /// A field with no prior value is allowed to be set: out-of-order sync can
    /// materialize a partial document before the create-composite carrying the
    /// immutable field merges, so rejecting first-set would false-reject the
    /// legitimate block.
    fn check_immutable_delta(
        crdts: &crdt::Crdts,
        baseline: &Document,
        field_name: &str,
        effective: &CrdtDelta,
    ) -> std::result::Result<(), MergeError> {
        let Some(prior) = baseline.get(field_name) else {
            return Ok(());
        };
        // An operation never restates a value, so only a state can be checked.
        let Some(delta) = effective.field() else {
            return Ok(());
        };
        if crdts
            .delta(effective, CType::None)
            .ok()
            .is_none_or(|crdt| crdt.replicates_ops())
        {
            return Ok(());
        }
        let data = delta.data;
        let preserves_prior = !data.is_empty()
            && match baseline.collection().field_by_name(field_name) {
                // A reload may use another variant (e.g. RFC3339 text for
                // DateTime). Compare the same declared vote as the merge.
                Some(field) if field.crdt_type == CType::LwwRegister => {
                    use crdt::FieldCrdt;
                    let register = crdt::field::LwwField;
                    register.block_state(field, 0, data).is_ok_and(|incoming| {
                        register
                            .state(field, 0, prior)
                            .is_ok_and(|old| old.value == incoming.value)
                    })
                }
                _ => {
                    let mut data = data;
                    ciborium::from_reader::<NormalValue, _>(&mut data)
                        .is_ok_and(|incoming| incoming == *prior)
                }
            };
        if !preserves_prior {
            return Err(MergeError::ImmutableFieldChanged(format!(
                "immutable field '{field_name}' cannot be changed"
            )));
        }
        Ok(())
    }

    async fn handle_encryption(
        &self,
        context: &CompositeMergeContext<'_, '_>,
        linked_block: &Block,
        encrypted_policy_checked: &mut bool,
    ) -> std::result::Result<EffectiveLinkedDelta, MergeError> {
        // A genesis planned to register its replica merges before the
        // provider holds the document: the registration commits with it.
        let registering = matches!(
            context.replica,
            crate::merge::replica::ReplicaStep::Register { .. }
        );
        if linked_block.encryption.is_some() && !*encrypted_policy_checked && !registering {
            *encrypted_policy_checked = true;
            if let (Some(collection), Some(hook)) = (
                context
                    .collection
                    .as_ref()
                    .filter(|collection| !self.is_governed(collection.schema())),
                self.composite_merge_hook(),
            ) {
                let no_owner = context.block.states_no_owner();
                if let Some(outcome) = hook
                    .on_encrypted_link(
                        context.doc_id_str,
                        collection.schema(),
                        context.metadata,
                        no_owner,
                    )
                    .await?
                {
                    return Ok(EffectiveLinkedDelta::Skip(outcome));
                }
            }
        }

        let mut effective_linked_delta = linked_block.delta.clone();
        if linked_block.encryption.is_some() {
            if let Some(data) = effective_linked_delta.field_data_mut() {
                match self
                    .decrypt_block_data_merge(
                        data,
                        linked_block.encryption.as_ref(),
                        Some(context.metadata),
                    )
                    .await
                {
                    Ok(decrypted) => *data = decrypted,
                    Err(error @ (MergeError::NeedsDecryptionKey(_) | MergeError::Kms(_)))
                        if !matches!(error, MergeError::Kms(kms::Error::AccessDenied { .. })) =>
                    {
                        return Err(error)
                    }
                    Err(error) if context.metadata.is_restore => {
                        return Err(restore_decrypt_failure(error, context.doc_id_str));
                    }
                    Err(MergeError::Storage(_) | MergeError::EncryptionBlockNotFound(_))
                        if matches!(
                            context.mode,
                            super::composite::CompositeMergeMode::History
                        ) =>
                    {
                        return Ok(EffectiveLinkedDelta::Skip(MergeOutcome::retryable_skip(
                            "history encrypted fields are not yet readable",
                        )));
                    }
                    Err(error) => {
                        tracing::debug!(
                            error = %error,
                            "Cannot decrypt field block, skipping field (canRead=false)"
                        );
                        return Ok(EffectiveLinkedDelta::SkipField);
                    }
                }
            }
        }

        Ok(EffectiveLinkedDelta::Delta(Box::new(
            effective_linked_delta,
        )))
    }
}

/// Why a restore stops on a field it cannot decrypt. A restore has every key
/// the backup holds stored before the heads that need it merge, and fetches
/// none: a key the node does not hold is one the backup did not deliver in
/// time, and the restore stops on it instead of skipping the field
/// (`defra.backup.car.import.missing_key`). Any other failure, a key that
/// does not decrypt or a store that cannot be read, keeps its own text.
fn restore_decrypt_failure(error: MergeError, doc_id: &str) -> MergeError {
    match error {
        MergeError::EncryptionBlockNotFound(_) => MergeError::RestoreKeyMissing {
            doc_id: doc_id.to_owned(),
        },
        error => error,
    }
}

#[cfg(test)]
mod restore_tests {
    use super::*;

    #[test]
    fn a_restore_reports_only_a_key_the_node_does_not_hold_as_missing() {
        let cid = defra_core::block::generate_cid_from_bytes(b"a key").unwrap();
        assert!(matches!(
            restore_decrypt_failure(MergeError::EncryptionBlockNotFound(cid), "bae-1"),
            MergeError::RestoreKeyMissing { doc_id } if doc_id == "bae-1"
        ));
        for error in [
            MergeError::MergeFailed("Decryption failed: aead::Error".into()),
            MergeError::Storage("the store is closed".into()),
            MergeError::BlockDecode("Failed to decode encryption block".into()),
        ] {
            let text = error.to_string();
            assert_eq!(restore_decrypt_failure(error, "bae-1").to_string(), text);
        }
    }
}
