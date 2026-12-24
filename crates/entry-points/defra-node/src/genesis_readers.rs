//! A document projector that grants the reader a document's genesis names.
//!
//! The engine already resolves a document's initial `reader` from a field of its
//! genesis ([`db::GenesisReadAccess::AddressedBy`]). A node grants it when it
//! first registers a replicated document whose genesis names that node's own
//! DID, and never grants a third party's DID: under the local document access
//! provider a create grants nothing, and only an external provider, which cannot
//! join the create's transaction, owes the grant from the create itself.
//! Choosing the field is the host's decision, which normally means writing a
//! projector. This one makes the choice ordinary configuration, so an embedder
//! can name the field instead of the engine.
//!
//! The field name is configuration on every node, not data in the document: the
//! document carries the *value*, and each node that should grant the reader has
//! to know which field to read.

use std::sync::Arc;

use db::{DocumentMutationContext, DocumentMutationProjector, GenesisReadAccess};
use rapidhash::{HashMapExt, RapidHashMap};

use crate::{Error, Result};

/// Per-collection genesis reader fields, as `Collection=field` pairs.
#[derive(Clone, Debug, Default)]
pub struct GenesisReaders {
    by_collection: RapidHashMap<String, String>,
}

impl GenesisReaders {
    /// Parse a comma-separated list of `Collection=field` pairs.
    ///
    /// A blank list is an empty projector, which grants nothing. Anything else
    /// that is not exactly one `Collection=field` pair is an error: a typo here
    /// silently withholds read access from the reader the document names, which
    /// is a hard failure to diagnose later. A collection or a field with
    /// whitespace inside its name is such a typo: neither can match a collection.
    pub fn parse(list: &str) -> Result<Self> {
        let list = list.trim();
        if list.is_empty() {
            return Ok(Self::default());
        }
        let mut by_collection = RapidHashMap::new();
        for entry in list.split(',') {
            let entry = entry.trim();
            let (collection, field) = entry.split_once('=').ok_or_else(|| {
                Error::InvalidGenesisReaders(format!("{entry:?} is not a Collection=field pair"))
            })?;
            let (collection, field) = (collection.trim(), field.trim());
            if field.contains('=') {
                return Err(Error::InvalidGenesisReaders(format!(
                    "{entry:?} is not exactly one Collection=field pair"
                )));
            }
            if collection.is_empty() || field.is_empty() {
                return Err(Error::InvalidGenesisReaders(format!(
                    "{entry:?} needs both a collection and a field"
                )));
            }
            if collection.contains(char::is_whitespace) || field.contains(char::is_whitespace) {
                return Err(Error::InvalidGenesisReaders(format!(
                    "{entry:?} names a collection or a field with whitespace in it"
                )));
            }
            if by_collection
                .insert(collection.to_owned(), field.to_owned())
                .is_some()
            {
                return Err(Error::InvalidGenesisReaders(format!(
                    "collection {collection:?} is named twice"
                )));
            }
        }
        Ok(Self { by_collection })
    }

    /// Whether this projector has anything to answer.
    pub fn is_empty(&self) -> bool {
        self.by_collection.is_empty()
    }

    /// The projector, for installing on a node builder.
    pub fn into_projector(self) -> Arc<dyn DocumentMutationProjector> {
        Arc::new(self)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl DocumentMutationProjector for GenesisReaders {
    fn genesis_read_access(
        &self,
        collection: &str,
        _policy: &str,
        _resource: &str,
    ) -> Option<GenesisReadAccess> {
        self.by_collection
            .get(collection)
            .map(|field| GenesisReadAccess::AddressedBy(field.clone()))
    }

    fn projects_documents(&self) -> bool {
        // This projector only answers where the reader is written down.
        false
    }

    async fn reconcile(&self, _context: &DocumentMutationContext<'_>) -> db::Result<()> {
        Ok(())
    }

    async fn project(
        &self,
        _context: &DocumentMutationContext<'_>,
        _collection: &str,
        _doc_id: &str,
    ) -> db::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pairs() {
        let readers = GenesisReaders::parse("Notes=addressee, Records = reader ").unwrap();
        assert_eq!(
            readers.genesis_read_access("Notes", "policy", "notes"),
            Some(GenesisReadAccess::AddressedBy("addressee".to_owned()))
        );
        assert_eq!(
            readers.genesis_read_access("Records", "policy", "records"),
            Some(GenesisReadAccess::AddressedBy("reader".to_owned()))
        );
        assert_eq!(
            readers.genesis_read_access("Other", "policy", "other"),
            None
        );
        assert!(!readers.is_empty());
        assert!(!readers.projects_documents());
    }

    #[test]
    fn an_empty_list_projects_nothing() {
        assert!(GenesisReaders::parse("").unwrap().is_empty());
        assert!(GenesisReaders::parse("  ").unwrap().is_empty());
    }

    #[test]
    fn rejects_malformed_pairs() {
        assert!(GenesisReaders::parse("Notes").is_err());
        assert!(GenesisReaders::parse("Notes=").is_err());
        assert!(GenesisReaders::parse("=reader").is_err());
        assert!(GenesisReaders::parse("Notes=reader,Notes=other").is_err());
        // An extra separator would otherwise be stored as part of the field
        // name, and the grant would silently find no field to read.
        assert!(GenesisReaders::parse("Note=addressee=typo").is_err());
        // An empty entry and a name with whitespace in it are typos too, and
        // neither can match a collection.
        assert!(GenesisReaders::parse("Notes=reader,,Records=reader").is_err());
        assert!(GenesisReaders::parse("My Notes=reader").is_err());
        assert!(GenesisReaders::parse("Notes=the reader").is_err());
    }
}
