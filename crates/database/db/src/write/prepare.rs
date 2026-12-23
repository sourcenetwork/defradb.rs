use std::sync::Arc;

use document::{Document, WritePreparation};
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use storage::corekv::Store;

use crate::{block::builder::DocRef, collection::Collection, database::DB};
use defra_core::encryption::EncryptionConfig;

mod embedding_batches;

use embedding_batches::resolve_embeddings;

mod signed_creates;
use signed_creates::attach_create_blocks;

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub(crate) enum PreparedKmsOperation {
    Get {
        cid: String,
    },
    /// Every key one read decrypts with, under its caller's identity.
    ReadKeys {
        cids: Vec<String>,
        caller_identity: Option<String>,
    },
    Generate {
        doc_id: String,
        field: Option<String>,
    },
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct PreparedKmsResponse {
    pub cid: String,
    pub key: Vec<u8>,
}

/// One key of a [`PreparedKmsOperation::ReadKeys`] answer: the key, or why
/// the KMS released none.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct PreparedReadKey {
    pub cid: String,
    pub key: Result<Vec<u8>, String>,
}

pub(crate) fn kms_input_request(
    operation: PreparedKmsOperation,
) -> query::prepared::PreparedInputRequest {
    query::prepared::PreparedInputRequest::new(
        query::prepared::PreparedInputKind::KmsKey,
        serde_json::to_vec(&operation).expect("prepared KMS operation is serializable"),
    )
}

/// Create blocks computed outside an auto-commit attempt. The complete schema
/// is checked at insertion because field semantics can change without a new
/// version ID.
#[derive(Debug, Clone)]
pub(crate) struct PreparedCreateBlocks {
    pub schema: Arc<schema::CollectionVersion>,
    pub computed: crate::block::builder::ComputedBlocks,
}

pub(crate) async fn prepare_keys<S>(
    db: &DB<S>,
    doc: &mut Document,
    identity: DocRef,
    modified_fields: Option<&RapidHashSet<String>>,
    config: Option<&EncryptionConfig>,
) -> query::error::Result<()>
where
    S: Store + 'static,
{
    prepare_keys_with_stores(db, doc, identity, modified_fields, config, None, None).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_keys_with_stores<S>(
    db: &DB<S>,
    doc: &mut Document,
    identity: DocRef,
    modified_fields: Option<&RapidHashSet<String>>,
    config: Option<&EncryptionConfig>,
    stores: Option<(&datastore::NamespaceView, &datastore::NamespaceView)>,
    prior: Option<&WritePreparation>,
) -> query::error::Result<()>
where
    S: Store + 'static,
{
    if let Some(prepared) = doc.write_preparation() {
        if prepared.collection_short_id != identity.collection_short_id
            || prepared.doc_short_id != identity.doc_short_id
        {
            return Err(query::error::QueryError::execution(
                "prepared write identity changed",
            ));
        }
        return Ok(());
    }
    let Some(kms) = db.kms() else { return Ok(()) };
    let mut prepared = WritePreparation::new(identity.collection_short_id, identity.doc_short_id);
    prepared.set_requires_kms_keys(true);
    let fields: Vec<_> = doc
        .values()
        .keys()
        .filter(|field| {
            field.as_str() != "_docID"
                && modified_fields.is_none_or(|fields| fields.contains(*field))
        })
        .cloned()
        .collect();
    let mut scopes: Vec<_> = fields
        .iter()
        .filter_map(|field| {
            config
                .filter(|config| config.should_encrypt_field(field))
                .map(|config| {
                    (
                        field.clone(),
                        config
                            .should_encrypt_individual_field(field)
                            .then(|| field.clone()),
                    )
                })
        })
        .collect();
    // An update's fields with no heads may take a fresh document key
    // (`field_encryption_source`), decided on the committed heads plus what
    // the request's earlier writes prepared; a create has no heads, so only
    // its explicit config encrypts it.
    let pending = prior
        .map(|prior| prior.written_fields.clone())
        .unwrap_or_default();
    let (scoped, written) = if modified_fields.is_some() {
        if let Some((blockstore, headstore)) = stores {
            crate::block::builder::doc_scope_fields(
                blockstore, headstore, identity, &fields, config, &pending,
            )
            .await
            .map_err(query::error::QueryError::execution)?
        } else {
            let txn = db
                .new_txn(true)
                .await
                .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
            let decided = {
                let blockstore = txn
                    .blockstore()
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
                let headstore = txn
                    .headstore()
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
                crate::block::builder::doc_scope_fields(
                    &blockstore,
                    &headstore,
                    identity,
                    &fields,
                    config,
                    &pending,
                )
                .await
                .map_err(query::error::QueryError::execution)?
            };
            txn.discard()
                .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
            decided
        }
    } else {
        let written = fields
            .iter()
            .map(|field| {
                let explicit = config.is_some_and(|config| config.should_encrypt_field(field));
                (field.clone(), explicit)
            })
            .collect();
        (RapidHashSet::default(), written)
    };
    prepared.doc_scope_fields = scoped;
    prepared.written_fields = pending;
    prepared.written_fields.extend(written);
    for field in fields {
        if prepared.doc_scope_fields.contains(&field) {
            scopes.push((field, None));
        }
    }
    // One key per scope: every field under document encryption shares the
    // document's key, as Go's one doc key per document.
    let mut generated = RapidHashMap::new();
    for (field, key_field) in scopes {
        let (cid, key) = match generated.get(&key_field) {
            Some(generated) => *generated,
            None => {
                let scope = kms::KeyScope::Document {
                    doc_id: hex::encode(identity.encode()),
                    field: key_field.clone(),
                };
                let fresh = kms
                    .generate_key(&kms::RequestContext::anonymous(), scope)
                    .await
                    .map_err(|e| {
                        query::error::QueryError::execution(format!("kms generate_key: {e}"))
                    })?;
                *generated.entry(key_field.clone()).or_insert(fresh)
            }
        };
        prepared.insert_scoped_key(field, cid, key, key_field);
    }
    doc.set_write_preparation(Arc::new(prepared));
    Ok(())
}

/// Fetch the one external input `request` names, outside any transaction, for
/// the per-request memo the next attempt reads it from. The single resolver of
/// every input kind a write prepares: embeddings, signatures, KMS keys and
/// node permissions.
pub(crate) async fn resolve_input<S>(
    db: &DB<S>,
    context: &defra_core::RequestContext,
    request: &query::prepared::PreparedInputRequest,
) -> query::error::Result<Arc<[u8]>>
where
    S: Store + 'static,
{
    match request.kind() {
        query::prepared::PreparedInputKind::Embedding => resolve_embeddings(db, &[request])
            .await?
            .pop()
            .ok_or_else(|| {
                query::error::QueryError::execution("embedding service returned nothing")
            }),
        query::prepared::PreparedInputKind::Signature => {
            resolve_signatures(db, context, &[request])
                .await?
                .pop()
                .ok_or_else(|| {
                    query::error::QueryError::execution("remote signer returned no signature")
                })
        }
        query::prepared::PreparedInputKind::KmsKey => {
            let operation: PreparedKmsOperation = serde_json::from_slice(request.exact_request())
                .map_err(|error| {
                query::error::QueryError::execution(format!(
                    "invalid prepared KMS request: {error}"
                ))
            })?;
            let kms = db.kms().ok_or_else(|| {
                query::error::QueryError::execution(
                    "prepared KMS input has no configured KMS provider",
                )
            })?;
            let (cid, key) = match operation {
                PreparedKmsOperation::ReadKeys {
                    cids,
                    caller_identity,
                } => {
                    let context = match caller_identity {
                        Some(did) => {
                            kms::RequestContext::with_user(identity::Did::new(&did).map_err(
                                |error| query::error::QueryError::execution(error.to_string()),
                            )?)
                        }
                        None => kms::RequestContext::anonymous(),
                    };
                    let cids = cids
                        .iter()
                        .map(|cid| {
                            cid::Cid::try_from(cid.as_str()).map_err(|error| {
                                query::error::QueryError::execution(format!(
                                    "invalid encryption CID in prepared KMS request: {error}"
                                ))
                            })
                        })
                        .collect::<query::error::Result<Vec<_>>>()?;
                    let answers = kms.get_keys_each(&context, &cids).await.map_err(|error| {
                        query::error::QueryError::execution(format!("kms get_keys: {error}"))
                    })?;
                    let keys: Vec<PreparedReadKey> = cids
                        .iter()
                        .zip(answers)
                        .map(|(cid, answer)| PreparedReadKey {
                            cid: cid.to_string(),
                            key: answer.map(|key| key.to_vec()).map_err(|e| e.to_string()),
                        })
                        .collect();
                    let response = serde_json::to_vec(&keys)
                        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
                    return Ok(std::sync::Arc::from(response));
                }
                PreparedKmsOperation::Get { cid } => {
                    let cid = cid::Cid::try_from(cid.as_str()).map_err(|error| {
                        query::error::QueryError::execution(format!(
                            "invalid encryption CID in prepared KMS request: {error}"
                        ))
                    })?;
                    let key = kms
                        .get_keys(&kms::RequestContext::anonymous(), &[cid])
                        .await
                        .map_err(|error| {
                            query::error::QueryError::execution(format!(
                                "kms get_keys for {cid}: {error}"
                            ))
                        })?
                        .wait_all()
                        .await
                        .map_err(|error| {
                            query::error::QueryError::execution(format!(
                                "kms get_keys for {cid}: {error}"
                            ))
                        })?
                        .remove(&cid)
                        .ok_or_else(|| {
                            query::error::QueryError::execution(format!(
                                "Encryption block {cid} not found"
                            ))
                        })?;
                    (cid, key.to_vec())
                }
                PreparedKmsOperation::Generate { doc_id, field } => {
                    let scope = kms::KeyScope::Document { doc_id, field };
                    let (cid, key) = kms
                        .generate_key(&kms::RequestContext::anonymous(), scope)
                        .await
                        .map_err(|error| {
                            query::error::QueryError::execution(format!(
                                "kms generate_key: {error}"
                            ))
                        })?;
                    (cid, key.to_vec())
                }
            };
            let response = serde_json::to_vec(&PreparedKmsResponse {
                cid: cid.to_string(),
                key,
            })
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
            Ok(std::sync::Arc::from(response))
        }
        query::prepared::PreparedInputKind::RelationshipOperation => {
            resolve_operations(db, context, &[request])
                .await?
                .pop()
                .ok_or_else(|| {
                    query::error::QueryError::execution("a relationship operation went unsigned")
                })
        }
        query::prepared::PreparedInputKind::NodePermission => {
            let (identity, collection_id, permission): (String, Option<String>, String) =
                serde_json::from_slice(request.exact_request()).map_err(|_| {
                    query::error::QueryError::execution("invalid prepared node permission request")
                })?;
            // An attempt with no acting identity asks for the wildcard actor.
            let identity = if identity == identity::Did::wildcard().as_str() {
                identity::Did::wildcard()
            } else {
                identity::Did::new(identity).map_err(|_| {
                    query::error::QueryError::execution(
                        "invalid identity in node permission request",
                    )
                })?
            };
            // The operation, whose Go order the check decides in one call.
            let permission = match permission.as_str() {
                "update-document" => acp::nac::NodePermission::DocumentUpdate,
                "delete-document" => acp::nac::NodePermission::DocumentDelete,
                "truncate-collection" => acp::nac::NodePermission::CollectionTruncate,
                _ => {
                    return Err(query::error::QueryError::execution(
                        "invalid prepared node permission",
                    ))
                }
            };
            // The attempt's identity is part of the request, not the
            // resolving context.
            let attempt =
                defra_core::RequestContext::default().with_identity(Some(identity.to_string()));
            db.check_collection_or_node_access_as(&attempt, collection_id.as_deref(), permission)
                .await
                .map_err(|error| query::error::QueryError::permission_denied(error.to_string()))?;
            // Nothing refused.
            Ok(std::sync::Arc::from(b"null".as_slice()))
        }
        query::prepared::PreparedInputKind::Allocation => {
            let exact = request.exact_request();
            let allocated = if exact.starts_with(b"chunk-late-short-id-v1") {
                db.next_doc_short_id()
                    .await
                    .map_err(|error| query::error::QueryError::execution(error.to_string()))?
            } else if exact.starts_with(b"chunk-late-retry-gen-v1") {
                db.peerstore()
                    .allocate_retry_marker_generation()
                    .await
                    .map_err(|error| query::error::QueryError::execution(error.to_string()))?
            } else {
                return Err(query::error::QueryError::execution(
                    "unsupported prepared allocation input",
                ));
            };
            Ok(std::sync::Arc::from(allocated.to_be_bytes().as_slice()))
        }
        kind => Err(query::error::QueryError::execution(format!(
            "prepared {kind:?} input resolution is not available"
        ))),
    }
}

/// Fetch a wave of external inputs at once, outside any transaction: the
/// signatures in one call per signer, the embeddings through their service,
/// every other input concurrently. One answer per request, in order.
pub(crate) async fn resolve_inputs<S>(
    db: &DB<S>,
    context: &defra_core::RequestContext,
    requests: Vec<query::prepared::PreparedInputRequest>,
) -> query::error::Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    use query::prepared::PreparedInputKind;
    let of_kind = |kind: Option<PreparedInputKind>| -> Vec<usize> {
        (0..requests.len())
            .filter(|index| {
                let found = requests[*index].kind();
                match kind {
                    Some(kind) => found == kind,
                    None => {
                        found != PreparedInputKind::Signature
                            && found != PreparedInputKind::Embedding
                            && found != PreparedInputKind::RelationshipOperation
                    }
                }
            })
            .collect()
    };
    let (signatures, embeddings, operations, others) = (
        of_kind(Some(PreparedInputKind::Signature)),
        of_kind(Some(PreparedInputKind::Embedding)),
        of_kind(Some(PreparedInputKind::RelationshipOperation)),
        of_kind(None),
    );
    let picked = |indices: &[usize]| -> Vec<&query::prepared::PreparedInputRequest> {
        indices.iter().map(|index| &requests[*index]).collect()
    };
    let (signature_requests, embedding_requests, operation_requests) = (
        picked(&signatures),
        picked(&embeddings),
        picked(&operations),
    );
    let (signed, embedded, chained, fetched) = futures::future::try_join4(
        resolve_signatures(db, context, &signature_requests),
        resolve_embeddings(db, &embedding_requests),
        resolve_operations(db, context, &operation_requests),
        futures::future::try_join_all(
            others
                .iter()
                .map(|index| resolve_input(db, context, &requests[*index])),
        ),
    )
    .await?;
    let mut answers: Vec<Option<Arc<[u8]>>> = vec![None; requests.len()];
    for (index, answer) in signatures
        .into_iter()
        .chain(embeddings)
        .chain(operations)
        .chain(others)
        .zip(
            signed
                .into_iter()
                .chain(embedded)
                .chain(chained)
                .chain(fetched),
        )
    {
        answers[index] = Some(answer);
    }
    answers
        .into_iter()
        .map(|answer| {
            answer.ok_or_else(|| {
                query::error::QueryError::execution("an external input went unanswered")
            })
        })
        .collect()
}

/// The relationship operations of a wave, signed a step of their chains at
/// a time: every operation whose predecessor is signed, with one signature
/// call for the step, so a wave of N chained operations costs N steps.
async fn resolve_operations<S>(
    db: &DB<S>,
    context: &defra_core::RequestContext,
    requests: &[&query::prepared::PreparedInputRequest],
) -> query::error::Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    let failed = |error: crate::access::relationships::RelationshipError| {
        query::error::QueryError::execution(error.to_string())
    };
    let mut wave = crate::access::relationships::Wave::new(requests).map_err(failed)?;
    loop {
        let ready = wave.ready().map_err(failed)?;
        if ready.is_empty() {
            break;
        }
        let asked: Vec<&query::prepared::PreparedInputRequest> = ready
            .iter()
            .flat_map(|ready| ready.signature_requests().iter())
            .collect();
        let values = resolve_signatures(db, context, &asked).await?;
        let mut values = values.into_iter();
        for ready in ready {
            let (Some(document), Some(block)) = (values.next(), values.next()) else {
                return Err(query::error::QueryError::execution(
                    "a relationship operation's signature went unanswered",
                ));
            };
            wave.sign(ready, &document, &block).map_err(failed)?;
        }
    }
    wave.answers().map_err(failed)
}

/// Every remote signature of a wave through the database's signature
/// service: one `sign_batch` call per signer for the whole wave, signed by
/// the signer the request's context names.
async fn resolve_signatures<S>(
    db: &DB<S>,
    context: &defra_core::RequestContext,
    requests: &[&query::prepared::PreparedInputRequest],
) -> query::error::Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    // A record signed with a key held here (a relationship operation, whose
    // signature is prepared outside the transaction recording it) is signed
    // here; everything else goes to the remote signer.
    let local = db
        .relationship_signer(context)
        .ok()
        .filter(crate::access::signed::Signer::is_local);
    let Some(local) = local else {
        return resolve_remote_signatures(db, context, requests).await;
    };
    let mut answers: Vec<Option<Arc<[u8]>>> = vec![None; requests.len()];
    let mut remote = Vec::new();
    for (index, request) in requests.iter().enumerate() {
        let input = defra_core::signing::RemoteSignatureInput::decode(request.exact_request());
        if let Some(input) = input.ok().filter(|input| local.answers(input)) {
            let value = local
                .sign_value(&input.data)
                .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
            answers[index] = Some(Arc::from(value));
        } else {
            remote.push(index);
        }
    }
    if !remote.is_empty() {
        let wanted: Vec<_> = remote.iter().map(|index| requests[*index]).collect();
        for (index, answer) in remote
            .into_iter()
            .zip(resolve_remote_signatures(db, context, &wanted).await?)
        {
            answers[index] = Some(answer);
        }
    }
    answers
        .into_iter()
        .map(|answer| {
            answer.ok_or_else(|| query::error::QueryError::execution("a signature went unanswered"))
        })
        .collect()
}

async fn resolve_remote_signatures<S>(
    db: &DB<S>,
    context: &defra_core::RequestContext,
    requests: &[&query::prepared::PreparedInputRequest],
) -> query::error::Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    let config = context.signing().ok_or_else(|| {
        query::error::QueryError::execution("remote signature input has no configured signer")
    })?;
    let keys = requests
        .iter()
        .map(|request| {
            let input = defra_core::signing::RemoteSignatureInput::decode(request.exact_request())
                .map_err(query::error::QueryError::Core)?;
            let remote = input
                .remote_signer(config)
                .map_err(query::error::QueryError::Core)?;
            Ok(crate::remote_inputs::Signature {
                signer: crate::remote_inputs::Signer {
                    remote,
                    authorization: input.authorization,
                },
                data: Arc::from(input.data),
            })
        })
        .collect::<query::error::Result<Vec<_>>>()?;
    db.remote_inputs()
        .signatures()
        .get_many(keys)
        .await
        .into_iter()
        .map(|signature| {
            signature.map_err(|error| query::error::QueryError::execution(error.to_string()))
        })
        .collect()
}

pub(crate) fn prepared_identity(doc: &Document) -> Option<DocRef> {
    doc.write_preparation()
        .map(|prepared| DocRef::new(prepared.collection_short_id, prepared.doc_short_id))
}

impl<S> crate::AutoCommitMutator<S>
where
    S: Store + 'static,
{
    pub(super) async fn prepare_request_write(
        &self,
        context: &defra_core::RequestContext,
        collection_name: &str,
        doc: Document,
        modified_fields: Option<RapidHashSet<String>>,
    ) -> query::error::Result<Document> {
        let collection = self.get_collection_or_err(collection_name)?;
        let context = &self.db.policy_context(&collection, context)?;
        let create = modified_fields.is_none();
        let mut doc = self
            .prepare_request_document(context, &collection, doc, modified_fields)
            .await?;
        if let Some(signer) = context.signing().filter(|_| create) {
            if signer.remote_signer.is_some() {
                let mut docs = self
                    .prepare_remote_creates(context, &collection, vec![doc])
                    .await?;
                return Ok(docs.remove(0));
            }
            let identity = prepared_identity(&doc).expect("create preparation assigns an identity");
            let blocks = crate::block::builder::compute_document_blocks_with_access(
                collection.crdts(),
                &doc,
                collection.schema(),
                identity,
                context.encryption(),
                Some(signer),
                None,
                &crate::block::builder::BlockAccess::first(context.attested()),
            )
            .map_err(|error| {
                query::error::QueryError::execution(format!(
                    "failed to prepare signed create blocks: {error}"
                ))
            })?;
            attach_create_blocks(&mut doc, &collection, blocks);
        }
        Ok(doc)
    }

    async fn prepare_request_document(
        &self,
        context: &defra_core::RequestContext,
        collection: &Collection,
        mut doc: Document,
        mut modified_fields: Option<RapidHashSet<String>>,
    ) -> query::error::Result<Document> {
        let generated_embeddings = if let Some(fields) = modified_fields.as_mut() {
            let generated = crate::search::embedding::set_embedding_with(
                self.db.remote_inputs().embeddings(),
                &collection.schema().vector_embeddings,
                &mut doc,
                false,
                Some(fields),
                &self.db.options().embedding_config(),
            )
            .await
            .map_err(|error| {
                query::error::QueryError::execution(format!("embedding error: {error}"))
            })?;
            fields.extend(generated.iter().cloned());
            for embedding in &collection.schema().vector_embeddings {
                if !fields.contains(&embedding.field_name)
                    && embedding
                        .fields
                        .iter()
                        .any(|source| fields.contains(source))
                {
                    fields.insert(embedding.field_name.clone());
                    if doc.get(&embedding.field_name).is_none() {
                        doc.set(&embedding.field_name, document::NormalValue::Null)
                            .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
                    }
                }
            }
            generated
        } else {
            crate::search::embedding::set_embedding_with(
                self.db.remote_inputs().embeddings(),
                &collection.schema().vector_embeddings,
                &mut doc,
                true,
                None,
                &self.db.options().embedding_config(),
            )
            .await
            .map_err(|error| {
                query::error::QueryError::execution(format!("embedding error: {error}"))
            })?
        };
        let signing_config = context.signing();
        let prepare_create = modified_fields.is_none()
            && (!generated_embeddings.is_empty() || signing_config.is_some());
        if self.db.kms().is_none() && !prepare_create {
            if modified_fields.is_none() && crate::write::prepare::prepared_identity(&doc).is_none()
            {
                let identity = DocRef::new(
                    collection.resolved_root_id(),
                    self.db
                        .next_doc_short_id()
                        .await
                        .map_err(|error| query::error::QueryError::execution(error.to_string()))?,
                );
                let mut preparation = document::WritePreparation::new(
                    identity.collection_short_id,
                    identity.doc_short_id,
                );
                preparation.set_requires_kms_keys(false);
                doc.set_write_preparation(Arc::new(preparation));
            }
            return Ok(doc);
        }
        let prior = doc.write_preparation().cloned();
        let identity = if let Some(prior) = &prior {
            doc.clear_write_preparation();
            DocRef::new(prior.collection_short_id, prior.doc_short_id)
        } else if modified_fields.is_some() {
            let txn = self
                .db
                .new_txn(true)
                .await
                .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
            let identity = {
                let systemstore = txn
                    .systemstore()
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
                let doc_id = doc.id().ok_or_else(|| {
                    query::error::QueryError::execution("update requires a document ID")
                })?;
                let (short_id, canonical) = collection
                    .require_doc_identity(&systemstore, doc_id)
                    .await
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
                doc.set_id(canonical);
                DocRef::new(collection.resolved_root_id(), short_id)
            };
            txn.discard()
                .map_err(|e| query::error::QueryError::execution(e.to_string()))?;
            identity
        } else {
            DocRef::new(
                collection.resolved_root_id(),
                self.db
                    .next_doc_short_id()
                    .await
                    .map_err(|e| query::error::QueryError::execution(e.to_string()))?,
            )
        };
        prepare_keys_with_stores(
            &self.db,
            &mut doc,
            identity,
            modified_fields.as_ref(),
            context.encryption(),
            None,
            prior.as_deref(),
        )
        .await?;

        if doc.write_preparation().is_none() {
            doc.set_write_preparation(Arc::new(WritePreparation::new(
                identity.collection_short_id,
                identity.doc_short_id,
            )));
        }
        Ok(doc)
    }
}
