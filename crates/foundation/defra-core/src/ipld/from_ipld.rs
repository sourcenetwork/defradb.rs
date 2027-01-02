//! Conversions from IPLD to DefraDB types.

use std::collections::BTreeMap;

use ipld_core::ipld::Ipld;

use crate::block::{
    Block, ChunkOfDelta, ChunkedFieldDelta, CollectionDefinitionDeltaPayload,
    CollectionDeltaPayload, CompositeDeltaPayload, CounterDeltaPayload, CrdtDelta,
    CustomDeltaPayload, DAGLink, Encryption, FieldDefinitionDeltaPayload, ImmutableDeltaPayload,
    JsonDeltaPayload, LwwDeltaPayload, PieceSettingsDelta, SetDeltaPayload, Signature,
    SignatureHeader, SignatureType, TextDeltaPayload, VectorEmbeddingDelta,
    VectorIndexDimensionsDelta, DEFAULT_CUTTER, DEFAULT_SPLITTER_VERSION,
};
use crate::{Error, Result};

impl TryFrom<&Ipld> for Block {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for Block, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        let delta_ipld = map
            .get("delta")
            .ok_or_else(|| Error::IpldError("Missing 'delta' field in Block".to_string()))?;
        let delta = CrdtDelta::try_from(delta_ipld)?;

        let heads = if let Some(heads_ipld) = map.get("heads") {
            Some(parse_cid_list(heads_ipld)?)
        } else {
            None
        };

        let links = if let Some(links_ipld) = map.get("links") {
            Some(parse_dag_links(links_ipld)?)
        } else {
            None
        };

        let encryption = if let Some(enc_ipld) = map.get("encryption") {
            Some(parse_cid(enc_ipld)?)
        } else {
            None
        };

        let signature = if let Some(sig_ipld) = map.get("signature") {
            Some(parse_cid(sig_ipld)?)
        } else {
            None
        };

        let no_owner = match map.get("noOwner") {
            None => false,
            Some(Ipld::Bool(true)) => true,
            Some(_) => {
                return Err(Error::IpldError(
                    "Field 'noOwner' in Block is written only as true".to_string(),
                ))
            }
        };

        Ok(Block {
            delta,
            heads,
            links,
            encryption,
            signature,
            no_owner,
        })
    }
}

impl TryFrom<Ipld> for Block {
    type Error = Error;

    fn try_from(ipld: Ipld) -> Result<Self> {
        Block::try_from(&ipld)
    }
}

impl TryFrom<&Ipld> for DAGLink {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for DAGLink, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        let name = parse_string(map, "name")?;
        let link = match map.get("link") {
            Some(Ipld::Link(cid)) => *cid,
            Some(other) => {
                return Err(Error::IpldError(format!(
                    "Field 'link' in DAGLink expected Link, got {}",
                    ipld_type_name(other)
                )))
            }
            None => return Err(Error::IpldError("Missing 'link' in DAGLink".to_string())),
        };

        Ok(DAGLink::new(name, link))
    }
}

impl TryFrom<&Ipld> for CrdtDelta {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for CrdtDelta, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        if let Some(lww) = map.get("lww") {
            return Ok(CrdtDelta::Lww(LwwDeltaPayload::try_from(lww)?));
        }
        if let Some(counter) = map.get("counter") {
            return Ok(CrdtDelta::Counter(CounterDeltaPayload::try_from(counter)?));
        }
        if let Some(composite) = map.get("composite") {
            return Ok(CrdtDelta::Composite(CompositeDeltaPayload::try_from(
                composite,
            )?));
        }
        if let Some(immutable) = map.get("immutable") {
            return Ok(CrdtDelta::Immutable(ImmutableDeltaPayload::try_from(
                immutable,
            )?));
        }
        if let Some(text) = map.get("text") {
            return Ok(CrdtDelta::Text(TextDeltaPayload::try_from(text)?));
        }
        if let Some(json) = map.get("json") {
            return Ok(CrdtDelta::Json(JsonDeltaPayload::try_from(json)?));
        }
        if let Some(set) = map.get("set") {
            return Ok(CrdtDelta::Set(SetDeltaPayload::try_from(set)?));
        }
        if let Some(custom) = map.get("custom") {
            return Ok(CrdtDelta::Custom(CustomDeltaPayload::try_from(custom)?));
        }
        if let Some(collection) = map.get("collection") {
            return Ok(CrdtDelta::Collection(CollectionDeltaPayload::try_from(
                collection,
            )?));
        }
        if let Some(field_def) = map.get("fieldDefinition") {
            return Ok(CrdtDelta::FieldDefinition(
                FieldDefinitionDeltaPayload::try_from(field_def)?,
            ));
        }
        if let Some(col_set) = map.get("collectionSet") {
            let inner = match col_set {
                Ipld::Map(m) => m,
                _ => {
                    return Err(Error::IpldError(
                        "Expected IPLD map for CollectionSetDelta".to_string(),
                    ))
                }
            };
            let priority = match inner.get("priority") {
                Some(Ipld::Integer(n)) => *n as u64,
                _ => 0,
            };
            return Ok(CrdtDelta::CollectionSet(
                crate::CollectionSetDeltaPayload::new(priority),
            ));
        }
        if let Some(col_def) = map.get("collectionDefinition") {
            return Ok(CrdtDelta::CollectionDefinition(Box::new(
                CollectionDefinitionDeltaPayload::try_from(col_def)?,
            )));
        }

        Err(Error::IpldError(format!(
            "Unknown CRDT delta type in IPLD map with keys: {:?}",
            map.keys().collect::<Vec<_>>()
        )))
    }
}

impl TryFrom<&Ipld> for LwwDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for LwwDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(LwwDeltaPayload {
            field_name: parse_string(map, "fieldName")?,
            priority: parse_u64(map, "priority")?,
            collection_version_id: parse_string(map, "schemaVersionID")?,
            data: parse_bytes(map, "data")?,
        })
    }
}

impl TryFrom<&Ipld> for CustomDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for CustomDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(CustomDeltaPayload {
            crdt: parse_string(map, "crdt")?,
            field_name: parse_string(map, "fieldName")?,
            priority: parse_u64(map, "priority")?,
            nonce: map
                .contains_key("nonce")
                .then(|| parse_i64(map, "nonce"))
                .transpose()?,
            collection_version_id: parse_string(map, "schemaVersionID")?,
            data: parse_bytes(map, "data")?,
        })
    }
}

impl TryFrom<&Ipld> for TextDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for TextDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(TextDeltaPayload {
            field_name: parse_string(map, "fieldName")?,
            priority: parse_u64(map, "priority")?,
            collection_version_id: parse_string(map, "schemaVersionID")?,
            data: parse_bytes(map, "data")?,
        })
    }
}

impl TryFrom<&Ipld> for JsonDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for JsonDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(JsonDeltaPayload {
            field_name: parse_string(map, "fieldName")?,
            priority: parse_u64(map, "priority")?,
            collection_version_id: parse_string(map, "schemaVersionID")?,
            data: parse_bytes(map, "data")?,
        })
    }
}

impl TryFrom<&Ipld> for SetDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for SetDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(SetDeltaPayload {
            field_name: parse_string(map, "fieldName")?,
            priority: parse_u64(map, "priority")?,
            collection_version_id: parse_string(map, "schemaVersionID")?,
            data: parse_bytes(map, "data")?,
        })
    }
}

impl TryFrom<&Ipld> for ImmutableDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for ImmutableDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };
        let fields = match map.get("fields") {
            Some(Ipld::Map(fields)) => fields
                .iter()
                .map(|(name, data)| match data {
                    Ipld::Bytes(bytes) => {
                        Ok((name.clone(), serde_bytes::ByteBuf::from(bytes.clone())))
                    }
                    other => Err(Error::IpldError(format!(
                        "Expected IPLD Bytes for immutable field '{name}', got {}",
                        ipld_type_name(other)
                    ))),
                })
                .collect::<Result<_>>()?,
            _ => {
                return Err(Error::IpldError(
                    "Expected IPLD map for ImmutableDeltaPayload.fields".to_string(),
                ))
            }
        };

        Ok(ImmutableDeltaPayload {
            priority: parse_u64(map, "priority")?,
            collection_version_id: parse_string(map, "schemaVersionID")?,
            fields,
        })
    }
}

impl TryFrom<&Ipld> for CounterDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for CounterDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(CounterDeltaPayload {
            field_name: parse_string(map, "fieldName")?,
            priority: parse_u64(map, "priority")?,
            nonce: parse_i64(map, "nonce")?,
            collection_version_id: parse_string(map, "schemaVersionID")?,
            data: parse_bytes(map, "data")?,
        })
    }
}

impl TryFrom<&Ipld> for CompositeDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for CompositeDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        let status = CompositeDeltaPayload::validate_status(parse_u8(map, "status")?)
            .map_err(Error::IpldError)?;

        Ok(CompositeDeltaPayload {
            collection_version_id: parse_string(map, "schemaVersionID")?,
            priority: parse_u64(map, "priority")?,
            status,
        })
    }
}

impl TryFrom<&Ipld> for CollectionDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for CollectionDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(CollectionDeltaPayload {
            collection_version_id: parse_string(map, "schemaVersionID")?,
            priority: parse_u64(map, "priority")?,
        })
    }
}

impl TryFrom<&Ipld> for FieldDefinitionDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for FieldDefinitionDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(FieldDefinitionDeltaPayload {
            priority: parse_u64(map, "priority")?,
            name: parse_optional_string(map, "name")?,
            crdt: parse_optional_u8(map, "crdt")?,
            custom_crdt: parse_optional_string(map, "customCrdt")?,
            scalar_kind: parse_optional_u8(map, "scalarKind")?,
            collection_id: parse_optional_string(map, "collectionID")?,
            relative_id: parse_optional_i32(map, "relativeID")?,
            is_array: parse_flag(map, "isArray")?,
            immutable: parse_flag(map, "immutable")?,
            policy_relation: parse_optional_string(map, "policyRelation")?,
            pieces: parse_optional_pieces(map, "pieces")?,
        })
    }
}

impl TryFrom<&Ipld> for PieceSettingsDelta {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let Ipld::Map(map) = ipld else {
            return Err(Error::IpldError(format!(
                "Expected IPLD map for PieceSettingsDelta, got {}",
                ipld_type_name(ipld)
            )));
        };
        Ok(PieceSettingsDelta {
            cutter: parse_string(map, "Cutter")?,
            version: parse_u32(map, "Version")?,
            min_kib: parse_u32(map, "MinKiB")?,
            avg_kib: parse_u32(map, "AvgKiB")?,
            max_kib: parse_u32(map, "MaxKiB")?,
        })
    }
}

impl TryFrom<&Ipld> for CollectionDefinitionDeltaPayload {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for CollectionDefinitionDeltaPayload, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(CollectionDefinitionDeltaPayload {
            priority: parse_u64(map, "priority")?,
            name: parse_optional_string(map, "name")?,
            query_select: parse_optional_bytes(map, "querySelect")?,
            query_transform: parse_optional_cid(map, "queryTransform")?,
            governance_root: parse_optional_string(map, "governance")?,
            is_branchable: parse_flag(map, "branchable")?,
            is_dagless: parse_flag(map, "dagless")?,
            policy_cid: parse_optional_cid(map, "policy")?,
            chunked_fields: match map.get("chunked") {
                Some(Ipld::List(list)) => list
                    .iter()
                    .map(ChunkedFieldDelta::try_from)
                    .collect::<Result<_>>()?,
                Some(other) => {
                    return Err(Error::IpldError(format!(
                        "Field 'chunked' expected List, got {}",
                        ipld_type_name(other)
                    )))
                }
                None => Vec::new(),
            },
            chunk_of: map
                .get("chunkOf")
                .map(ChunkOfDelta::try_from)
                .transpose()?
                .map(Box::new),
            embedding_generation: parse_optional_string(map, "embeddingGeneration")?,
            vector_embeddings: match map.get("vectorEmbeddings") {
                Some(Ipld::List(list)) => list
                    .iter()
                    .map(VectorEmbeddingDelta::try_from)
                    .collect::<Result<_>>()?,
                Some(other) => {
                    return Err(Error::IpldError(format!(
                        "Field 'vectorEmbeddings' expected List, got {}",
                        ipld_type_name(other)
                    )))
                }
                None => Vec::new(),
            },
            vector_index_dimensions: match map.get("vectorIndexDimensions") {
                Some(Ipld::List(list)) => list
                    .iter()
                    .map(VectorIndexDimensionsDelta::try_from)
                    .collect::<Result<_>>()?,
                Some(other) => {
                    return Err(Error::IpldError(format!(
                        "Field 'vectorIndexDimensions' expected List, got {}",
                        ipld_type_name(other)
                    )))
                }
                None => Vec::new(),
            },
        })
    }
}

impl TryFrom<&Ipld> for ChunkedFieldDelta {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let Ipld::Map(map) = ipld else {
            return Err(Error::IpldError(format!(
                "Expected IPLD map for ChunkedFieldDelta, got {}",
                ipld_type_name(ipld)
            )));
        };
        Ok(ChunkedFieldDelta {
            field: parse_string(map, "field")?,
            max_chars: parse_u32(map, "maxChars")?,
            overlap: parse_u32(map, "overlap")?,
            splitter_version: match map.contains_key("splitterVersion") {
                true => parse_u32(map, "splitterVersion")?,
                false => DEFAULT_SPLITTER_VERSION,
            },
            cutter: match map.contains_key("cutter") {
                true => parse_string(map, "cutter")?,
                false => DEFAULT_CUTTER.to_string(),
            },
        })
    }
}

impl TryFrom<&Ipld> for ChunkOfDelta {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let Ipld::Map(map) = ipld else {
            return Err(Error::IpldError(format!(
                "Expected IPLD map for ChunkOfDelta, got {}",
                ipld_type_name(ipld)
            )));
        };
        Ok(ChunkOfDelta {
            collection: parse_string(map, "collection")?,
            field: parse_string(map, "field")?,
        })
    }
}

impl TryFrom<&Ipld> for VectorEmbeddingDelta {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let Ipld::Map(map) = ipld else {
            return Err(Error::IpldError(format!(
                "Expected IPLD map for VectorEmbeddingDelta, got {}",
                ipld_type_name(ipld)
            )));
        };
        let fields = match map.get("fields") {
            Some(Ipld::List(list)) => list
                .iter()
                .map(|item| match item {
                    Ipld::String(s) => Ok(s.clone()),
                    other => Err(Error::IpldError(format!(
                        "Field 'fields' element expected String, got {}",
                        ipld_type_name(other)
                    ))),
                })
                .collect::<Result<_>>()?,
            Some(other) => {
                return Err(Error::IpldError(format!(
                    "Field 'fields' expected List, got {}",
                    ipld_type_name(other)
                )))
            }
            None => Vec::new(),
        };
        Ok(VectorEmbeddingDelta {
            field_name: parse_string(map, "fieldName")?,
            fields,
            model: parse_optional_string(map, "model")?.unwrap_or_default(),
            provider: parse_optional_string(map, "provider")?.unwrap_or_default(),
            template: parse_optional_string(map, "template")?.unwrap_or_default(),
            url: parse_optional_string(map, "url")?.unwrap_or_default(),
            max_tokens: match map.get("maxTokens") {
                Some(_) => Some(parse_u32(map, "maxTokens")?),
                None => None,
            },
        })
    }
}

impl TryFrom<&Ipld> for VectorIndexDimensionsDelta {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let Ipld::Map(map) = ipld else {
            return Err(Error::IpldError(format!(
                "Expected IPLD map for VectorIndexDimensionsDelta, got {}",
                ipld_type_name(ipld)
            )));
        };
        Ok(VectorIndexDimensionsDelta {
            name: parse_string(map, "name")?,
            dimensions: parse_u32(map, "dimensions")?,
        })
    }
}

fn parse_u32(map: &BTreeMap<String, Ipld>, key: &str) -> Result<u32> {
    let value = parse_u64(map, key)?;
    u32::try_from(value)
        .map_err(|_| Error::IpldError(format!("Field '{key}' value {value} exceeds u32")))
}

impl TryFrom<&Ipld> for Encryption {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for Encryption, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        Ok(Encryption {
            key: parse_bytes(map, "key")?,
        })
    }
}

impl TryFrom<&Ipld> for Signature {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for Signature, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        let header_ipld = map
            .get("header")
            .ok_or_else(|| Error::IpldError("Missing 'header' in Signature".to_string()))?;

        Ok(Signature {
            header: SignatureHeader::try_from(header_ipld)?,
            value: parse_bytes(map, "value")?,
        })
    }
}

impl TryFrom<&Ipld> for SignatureHeader {
    type Error = Error;

    fn try_from(ipld: &Ipld) -> Result<Self> {
        let map = match ipld {
            Ipld::Map(m) => m,
            _ => {
                return Err(Error::IpldError(format!(
                    "Expected IPLD map for SignatureHeader, got {}",
                    ipld_type_name(ipld)
                )))
            }
        };

        let sig_type = match map.get("type") {
            Some(Ipld::String(s)) => match s.as_str() {
                "ES256K" => SignatureType::ES256K,
                "ES256" => SignatureType::ES256,
                "EdDSA" => SignatureType::EdDSA,
                "BLS_AUG_V1" => SignatureType::BLSAugV1,
                "ML-DSA-65" => SignatureType::MlDsa65,
                other => {
                    return Err(Error::IpldError(format!(
                        "Unknown signature type: {}",
                        other
                    )))
                }
            },
            Some(other) => {
                return Err(Error::IpldError(format!(
                    "Field 'type' in SignatureHeader expected String, got {}",
                    ipld_type_name(other)
                )))
            }
            None => {
                return Err(Error::IpldError(
                    "Missing 'type' in SignatureHeader".to_string(),
                ))
            }
        };

        Ok(SignatureHeader {
            sig_type,
            identity: parse_bytes(map, "identity")?,
        })
    }
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Get a human-readable type name for IPLD values (for error messages)
fn ipld_type_name(ipld: &Ipld) -> &'static str {
    match ipld {
        Ipld::Null => "Null",
        Ipld::Bool(_) => "Bool",
        Ipld::Integer(_) => "Integer",
        Ipld::Float(_) => "Float",
        Ipld::String(_) => "String",
        Ipld::Bytes(_) => "Bytes",
        Ipld::List(_) => "List",
        Ipld::Map(_) => "Map",
        Ipld::Link(_) => "Link",
    }
}

fn parse_cid(ipld: &Ipld) -> Result<cid::Cid> {
    match ipld {
        Ipld::Link(cid) => Ok(*cid),
        _ => Err(Error::IpldError(format!(
            "Expected IPLD Link, got {}",
            ipld_type_name(ipld)
        ))),
    }
}

fn parse_cid_list(ipld: &Ipld) -> Result<Vec<cid::Cid>> {
    match ipld {
        Ipld::List(items) => items.iter().map(parse_cid).collect(),
        _ => Err(Error::IpldError(format!(
            "Expected IPLD List of Links, got {}",
            ipld_type_name(ipld)
        ))),
    }
}

fn parse_dag_links(ipld: &Ipld) -> Result<Vec<DAGLink>> {
    match ipld {
        Ipld::List(items) => items.iter().map(DAGLink::try_from).collect(),
        _ => Err(Error::IpldError(format!(
            "Expected IPLD List of DAGLinks, got {}",
            ipld_type_name(ipld)
        ))),
    }
}

fn parse_string(map: &BTreeMap<String, Ipld>, key: &str) -> Result<String> {
    match map.get(key) {
        Some(Ipld::String(s)) => Ok(s.clone()),
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected String, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Err(Error::IpldError(format!("Missing field '{}'", key))),
    }
}

fn parse_bytes(map: &BTreeMap<String, Ipld>, key: &str) -> Result<Vec<u8>> {
    match map.get(key) {
        Some(Ipld::Bytes(b)) => Ok(b.clone()),
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Bytes, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Err(Error::IpldError(format!("Missing field '{}'", key))),
    }
}

fn parse_u64(map: &BTreeMap<String, Ipld>, key: &str) -> Result<u64> {
    match map.get(key) {
        Some(Ipld::Integer(i)) => {
            if *i < 0 || *i > u64::MAX as i128 {
                return Err(Error::IpldError(format!(
                    "Field '{}' value {} out of u64 range (0 to {})",
                    key,
                    i,
                    u64::MAX
                )));
            }
            Ok(*i as u64)
        }
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Integer, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Err(Error::IpldError(format!("Missing field '{}'", key))),
    }
}

fn parse_i64(map: &BTreeMap<String, Ipld>, key: &str) -> Result<i64> {
    match map.get(key) {
        Some(Ipld::Integer(i)) => {
            if *i < i64::MIN as i128 || *i > i64::MAX as i128 {
                return Err(Error::IpldError(format!(
                    "Field '{}' value {} out of i64 range ({} to {})",
                    key,
                    i,
                    i64::MIN,
                    i64::MAX
                )));
            }
            Ok(*i as i64)
        }
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Integer, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Err(Error::IpldError(format!("Missing field '{}'", key))),
    }
}

fn parse_u8(map: &BTreeMap<String, Ipld>, key: &str) -> Result<u8> {
    match map.get(key) {
        Some(Ipld::Integer(i)) => {
            if *i < 0 || *i > u8::MAX as i128 {
                return Err(Error::IpldError(format!(
                    "Field '{}' value {} out of u8 range (0 to {})",
                    key,
                    i,
                    u8::MAX
                )));
            }
            Ok(*i as u8)
        }
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Integer, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Err(Error::IpldError(format!("Missing field '{}'", key))),
    }
}

// ============================================================================
// Optional Field Parsers (with proper type checking)
// ============================================================================

/// Parse a flag whose absence means false, which is how it is serialised.
///
/// A present value of the wrong type is an error rather than a silent false:
/// these flags carry commitments, and the serde codec rejects the same bytes,
/// so a lenient reading here would have the two decoders disagree about what a
/// peer's block says.
fn parse_flag(map: &BTreeMap<String, Ipld>, key: &str) -> Result<bool> {
    match map.get(key) {
        Some(Ipld::Bool(flag)) => Ok(*flag),
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Bool, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Ok(false),
    }
}

/// Parse an optional string field. Returns error if field exists but has wrong type.
fn parse_optional_string(map: &BTreeMap<String, Ipld>, key: &str) -> Result<Option<String>> {
    match map.get(key) {
        Some(Ipld::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected String, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Ok(None),
    }
}

/// Parse an optional u8 field with bounds checking. Returns error if field exists but has wrong type or is out of range.
fn parse_optional_u8(map: &BTreeMap<String, Ipld>, key: &str) -> Result<Option<u8>> {
    match map.get(key) {
        Some(Ipld::Integer(i)) => {
            if *i < 0 || *i > u8::MAX as i128 {
                Err(Error::IpldError(format!(
                    "Field '{}' value {} out of u8 range (0 to {})",
                    key,
                    i,
                    u8::MAX
                )))
            } else {
                Ok(Some(*i as u8))
            }
        }
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Integer, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Ok(None),
    }
}

/// Parse an optional i32 field with bounds checking. Returns error if field exists but has wrong type or is out of range.
fn parse_optional_i32(map: &BTreeMap<String, Ipld>, key: &str) -> Result<Option<i32>> {
    match map.get(key) {
        Some(Ipld::Integer(i)) => {
            if *i < i32::MIN as i128 || *i > i32::MAX as i128 {
                Err(Error::IpldError(format!(
                    "Field '{}' value {} out of i32 range ({} to {})",
                    key,
                    i,
                    i32::MIN,
                    i32::MAX
                )))
            } else {
                Ok(Some(*i as i32))
            }
        }
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Integer, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Ok(None),
    }
}

/// Parse an optional bytes field. Returns error if field exists but has wrong type.
fn parse_optional_bytes(map: &BTreeMap<String, Ipld>, key: &str) -> Result<Option<Vec<u8>>> {
    match map.get(key) {
        Some(Ipld::Bytes(b)) => Ok(Some(b.clone())),
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Bytes, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Ok(None),
    }
}

/// Parse an optional `@pieces` settings field.
fn parse_optional_pieces(
    map: &BTreeMap<String, Ipld>,
    key: &str,
) -> Result<Option<PieceSettingsDelta>> {
    match map.get(key) {
        Some(ipld) => Ok(Some(PieceSettingsDelta::try_from(ipld)?)),
        None => Ok(None),
    }
}

/// Parse an optional CID/Link field. Returns error if field exists but has wrong type.
fn parse_optional_cid(map: &BTreeMap<String, Ipld>, key: &str) -> Result<Option<cid::Cid>> {
    match map.get(key) {
        Some(Ipld::Link(c)) => Ok(Some(*c)),
        Some(other) => Err(Error::IpldError(format!(
            "Field '{}' expected Link, got {}",
            key,
            ipld_type_name(other)
        ))),
        None => Ok(None),
    }
}
