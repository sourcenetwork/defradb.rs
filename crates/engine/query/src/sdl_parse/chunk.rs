//! `@chunk`: adds the generated chunk collection.
//!
//! For `body: String @chunk` on `Article`, it adds a type `Article__body_chunk`
//! with `source`, `text`, `hash` and `sourceCID`. An `@embedding` of `body`
//! moves to the chunk type, embedding each chunk's text. This runs before
//! relations are resolved, so it is built like any other type.

use chunk_split::split::{ChunkConfig, Cutters, SplitterVersion};
use defra_core::{ChunkStore, DEFAULT_CUTTER, DEFAULT_STORE};
use graphql_parser::schema::{Directive, Value};
use schema::{
    chunk_collection_name, template_reads, CType, ChunkSource, ChunkedField, CHUNK_HASH_FIELD,
    CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_FIELD, CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD,
};

use crate::error::{QueryError, Result};

use super::directives::{
    directive_u32, get_directive_arg, known_directive_arguments, ChunkDirective, IndexConfig,
};
use super::parser::{ParsedField, ParsedType, ParsedTypeDef, ParsedTypeDirectives, SdlParser};

const DEFAULT_CHUNK_MAX_CHARS: u32 = 1600;

/// One `@chunk` field found while parsing.
struct ChunkSpec {
    parent: String,
    field: String,
    config: ChunkDirective,
}

/// The argument names, written as a list: `a, b and c`.
fn argument_names(known: &[&str]) -> String {
    match known.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// Reads `@chunk` on the field `owner`, written as `Type.field` for errors.
pub(super) fn parse_chunk_directive(
    directive: &Directive<'_, String>,
    owner: &str,
    cutters: &Cutters,
) -> Result<ChunkDirective> {
    let known = known_directive_arguments("chunk");
    for (i, (name, _)) in directive.arguments.iter().enumerate() {
        if !known.contains(&name.as_str()) {
            return Err(QueryError::parse(format!(
                "@chunk has no argument {name}. It takes {}. Field: {owner}",
                argument_names(known)
            )));
        }
        if directive.arguments[..i]
            .iter()
            .any(|(seen, _)| seen == name)
        {
            return Err(QueryError::parse(format!(
                "@chunk has {name} twice. Field: {owner}"
            )));
        }
    }
    let read = |name: &str, default: u32| -> Result<u32> {
        get_directive_arg(directive, name)
            .map(|value| {
                directive_u32(name, value)
                    .map_err(|e| QueryError::parse(format!("@chunk {e}. Field: {owner}")))
            })
            .unwrap_or(Ok(default))
    };
    let max_chars = read("maxChars", DEFAULT_CHUNK_MAX_CHARS)?;
    schema::ensure_chunk_max_chars(owner, max_chars)
        .map_err(|error| QueryError::parse(error.to_string()))?;
    let overlap = read("overlap", 0)?;
    // Resolved here, where the definition is written, so a name this node lacks
    // is a parse error rather than a field it silently never cuts. A definition
    // learned from a peer is kept as written, and fails its first cut or check.
    let named = match get_directive_arg(directive, "cutter") {
        None => DEFAULT_CUTTER.to_string(),
        Some(Value::String(name)) | Some(Value::Enum(name)) => name.clone(),
        Some(_) => {
            return Err(QueryError::parse(format!(
                "@chunk cutter must be a string. Field: {owner}"
            )))
        }
    };
    let store = match get_directive_arg(directive, "store") {
        None => DEFAULT_STORE,
        Some(Value::String(name)) | Some(Value::Enum(name)) => ChunkStore::from_sdl_name(name)
            .ok_or_else(|| {
                QueryError::parse(format!(
                    "@chunk store must be COLLECTION or INDEX. Field: {owner}"
                ))
            })?,
        Some(_) => {
            return Err(QueryError::parse(format!(
                "@chunk store must be COLLECTION or INDEX. Field: {owner}"
            )))
        }
    };
    let config = ChunkConfig::new(
        SplitterVersion::CURRENT.number(),
        max_chars as usize,
        overlap as usize,
    )
    .map_err(|error| QueryError::parse(format!("@chunk {error}. Field: {owner}")))?;
    let provided = cutters
        .cutter(&named, config)
        .map_err(|error| QueryError::parse(format!("{error}. Field: {owner}")))?;
    Ok(ChunkDirective {
        max_chars,
        overlap,
        cutter: provided.name().to_string(),
        store,
    })
}

fn scalar(base: &str, is_list: bool) -> ParsedType {
    ParsedType {
        base_type: base.to_string(),
        is_list,
        is_non_null: false,
        element_non_null: false,
    }
}

fn field(name: &str, field_type: ParsedType) -> ParsedField {
    ParsedField {
        name: name.to_string(),
        field_type,
        directives: Default::default(),
    }
}

/// Moves the parent's `@embedding` fields over `chunked`, with their indexes, onto the chunks.
fn take_embedded_fields(parent: &mut ParsedTypeDef, chunked: &str) -> Result<Vec<ParsedField>> {
    let (embedded, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut parent.fields)
        .into_iter()
        .partition(|f| {
            f.directives.embedding.as_ref().is_some_and(|embedding| {
                embedding.fields.iter().any(|source| source == chunked)
                    || template_reads(&embedding.template, chunked)
            })
        });
    parent.fields = kept;
    embedded
        .into_iter()
        .map(|mut moved| {
            let embedding = moved
                .directives
                .embedding
                .as_mut()
                .expect("partitioned on it");
            if embedding.fields.len() != 1 || !embedding.template.is_empty() {
                return Err(QueryError::parse(format!(
                    "@embedding over a @chunk field must embed only that field. Field: {}.{}",
                    parent.name, moved.name
                )));
            }
            embedding.fields = vec![CHUNK_TEXT_FIELD.to_string()];
            Ok(moved)
        })
        .collect()
}

impl SdlParser<'_> {
    /// Adds the generated chunk type for every `@chunk` field,
    /// with the settings both sides record. They are set before IDs are
    /// computed, because the IDs commit to them.
    pub(super) fn synthesize_chunk_types(&mut self) -> Result<()> {
        let mut specs = Vec::new();
        for parent in self.definition_order.clone() {
            let Some(type_def) = self.type_defs.get(&parent) else {
                continue;
            };
            for f in &type_def.fields {
                let Some(config) = f.directives.chunk.clone() else {
                    continue;
                };
                let chunkable = matches!(
                    f.directives.crdt_type,
                    None | Some(CType::LwwRegister | CType::Text)
                );
                if f.field_type.base_type != "String" || f.field_type.is_list || !chunkable {
                    return Err(QueryError::parse(format!(
                        "@chunk is only allowed on a String field with the LWW or Text CRDT. Field: {}.{}",
                        parent, f.name
                    )));
                }
                let text_is_embedded = f.directives.crdt_type == Some(CType::Text)
                    && type_def.fields.iter().any(|embedding| {
                        embedding
                            .directives
                            .embedding
                            .as_ref()
                            .is_some_and(|embedding| {
                                embedding.fields.iter().any(|source| source == &f.name)
                                    || template_reads(&embedding.template, &f.name)
                            })
                    });
                if text_is_embedded {
                    return Err(QueryError::parse(format!(
                        "@chunk on a Text CRDT field cannot have an @embedding. Field: {}.{}",
                        parent, f.name
                    )));
                }
                if type_def.is_interface {
                    return Err(QueryError::parse(format!(
                        "@chunk is not allowed on an interface. Field: {}.{}",
                        parent, f.name
                    )));
                }
                let model_limit = type_def
                    .fields
                    .iter()
                    .filter_map(|embedded| embedded.directives.embedding.as_ref())
                    .filter(|embedding| {
                        embedding.fields.iter().any(|source| source == &f.name)
                            || template_reads(&embedding.template, &f.name)
                    })
                    .filter_map(|embedding| embedding.max_tokens.filter(|tokens| *tokens > 0))
                    .min();
                let config = ChunkDirective {
                    max_chars: model_limit
                        .map_or(config.max_chars, |limit| config.max_chars.min(limit)),
                    ..config
                };
                let owner = format!("{parent}.{}", f.name);
                schema::ensure_chunk_max_chars(&owner, config.max_chars)
                    .map_err(|error| QueryError::parse(error.to_string()))?;
                specs.push(ChunkSpec {
                    parent: parent.clone(),
                    field: f.name.clone(),
                    config,
                });
            }
        }

        for spec in &specs {
            let chunk_type = chunk_collection_name(&spec.parent, &spec.field);
            // Re-adding an existing parent fails later as "collection already exists",
            // the same as for a plain type.
            let readded = self.known_collections.contains_key(&spec.parent);
            if self.type_defs.contains_key(&chunk_type)
                || (!readded && self.known_collections.contains_key(&chunk_type))
            {
                return Err(QueryError::parse(format!(
                    "@chunk needs the type name {chunk_type}, which is already taken"
                )));
            }
            let Some(parent) = self.type_defs.get_mut(&spec.parent) else {
                continue;
            };
            let embedded = take_embedded_fields(parent, &spec.field)?;
            parent.directives.chunked_fields.push(ChunkedField {
                field_name: spec.field.clone(),
                max_chars: spec.config.max_chars,
                overlap: spec.config.overlap,
                splitter_version: chunk_split::split::SplitterVersion::CURRENT.number(),
                cutter: spec.config.cutter.clone(),
                store: spec.config.store,
            });

            // One index on `_sourceID`, `hash` and `sourceCID` lists a parent's
            // chunks with all a write decides on, so it reads no chunk.
            let mut source = field(CHUNK_SOURCE_FIELD, scalar(&spec.parent, false));
            source.directives.is_primary = true;
            source.directives.index.push(IndexConfig {
                includes: vec![
                    (CHUNK_HASH_FIELD.to_string(), false),
                    (CHUNK_SOURCE_CID_FIELD.to_string(), false),
                ],
                ..IndexConfig::default()
            });
            let position = self
                .definition_order
                .iter()
                .position(|name| *name == spec.parent)
                .map_or(self.definition_order.len(), |i| i + 1);
            self.definition_order.insert(position, chunk_type.clone());
            let mut fields = vec![
                source,
                field(CHUNK_TEXT_FIELD, scalar("String", false)),
                field(CHUNK_HASH_FIELD, scalar("String", false)),
                field(CHUNK_SOURCE_CID_FIELD, scalar("String", false)),
            ];
            for moved in embedded {
                if [
                    CHUNK_SOURCE_ID_FIELD,
                    CHUNK_SOURCE_FIELD,
                    CHUNK_TEXT_FIELD,
                    CHUNK_HASH_FIELD,
                    CHUNK_SOURCE_CID_FIELD,
                ]
                .contains(&moved.name.as_str())
                {
                    return Err(QueryError::parse(format!(
                        "@chunk needs the field name {chunk_type}.{}, which is already taken",
                        moved.name
                    )));
                }
                fields.push(moved);
            }
            self.type_defs.insert(
                chunk_type.clone(),
                ParsedTypeDef {
                    name: chunk_type,
                    fields,
                    directives: ParsedTypeDirectives {
                        chunk_of: Some(ChunkSource {
                            collection: spec.parent.clone(),
                            field_name: spec.field.clone(),
                        }),
                        ..ParsedTypeDirectives::default()
                    },
                    is_interface: false,
                },
            );
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "chunk_tests.rs"]
mod tests;
