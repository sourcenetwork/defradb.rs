//! GraphQL SDL parsing to create CollectionVersion schemas
//!
//! This module parses GraphQL Schema Definition Language (SDL) and converts
//! type definitions into DefraDB CollectionVersion schemas.
//!
//! # Module Organization
//!
//! - `parser`: Main SdlParser struct and parse logic
//! - `directives`: Directive parsing
//! - `warnings`: Warning types
//! - `fields`: Field and directive parsing
//! - `validation`: Schema validation
//! - `builder`: Collection building
//! - `builder_cycles`: Circular relation detection
//! - `builder_field_kinds`: Field kind resolution
//! - `field_type_refusal`: Field type declarations that are refused
//! - `chunk`: Generated `@chunk` collections and list fields
//! - `pieces`: `@pieces` settings on `Blob` fields
//! - `helpers`: Shared parsing utilities
//! - `prescan`: Pre-parse scanning for missing field types and empty types
//! - `word_char`: Unicode `\w` character predicate for pre-scanning

mod builder;
mod builder_cycles;
mod builder_field_kinds;
mod chunk;
mod directives;
mod field_type_refusal;
mod fields;
mod helpers;
mod parser;
mod pieces;
mod prescan;
mod validation;
mod warnings;
mod word_char;

pub(crate) use chunk::DEFAULT_CHUNK_MAX_CHARS;
pub use directives::ParsedDirectives;
#[cfg(test)]
pub(crate) use directives::{
    known_directive_arguments, KNOWN_FIELD_DIRECTIVES, KNOWN_TYPE_DIRECTIVES,
};
pub use field_type_refusal::{
    FieldTypeRefusal, FieldTypeRefusals, UNSUPPORTED_FIELD_TYPE_ERROR_CODE,
};
pub use parser::{parse_sdl, parse_sdl_with_known_collections, parse_sdl_with_warnings, SdlParser};
pub use warnings::{DirectiveLocation, ParseOutput, ParseWarning};
