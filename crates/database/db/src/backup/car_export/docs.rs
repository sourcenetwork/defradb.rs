//! The documents an export covers, read a page at a time in DocID order from
//! the DocID index (`/d/p/`), each once under its own DocID: an alias an
//! import registered shares its document's short ID and is passed over.
//!
//! A pass names the collections it wants, and an entry of any other is passed
//! over on its DocRef alone, before the alias check's point read: each
//! document is read in full only by the passes that write or check it.

use cid::Cid;
use datastore::NamespaceView;
use storage::corekv::Key;
use storage::keys::doc_id_index::{DocIDToDocRefKey, DocRef};

use super::pages::Pages;
use super::scope::{Covered, Scope};
use crate::backup::BackupError;

/// One covered document.
pub(super) struct Doc<'scope> {
    pub doc_id: String,
    pub short_id: u64,
    pub collection: &'scope Covered,
}

/// Whether a pass wants the documents of a covered collection.
pub(super) type Wants = fn(&Covered) -> bool;

/// A walk over the covered documents of the collections a pass wants.
pub(super) struct Docs<'scope> {
    systemstore: NamespaceView,
    scope: &'scope Scope,
    wants: Wants,
    pages: Pages,
}

impl<'scope> Docs<'scope> {
    pub fn new(systemstore: NamespaceView, scope: &'scope Scope, wants: Wants) -> Self {
        let mut prefix = DocIDToDocRefKey::new("").bytes();
        prefix.push(b'/');
        Self {
            pages: Pages::new(systemstore.clone(), prefix),
            systemstore,
            scope,
            wants,
        }
    }

    /// The next covered document, `None` after the last.
    pub async fn next(&mut self) -> crate::Result<Option<Doc<'scope>>> {
        loop {
            let Some(pair) = self.pages.next().await? else {
                return Ok(None);
            };
            let doc_ref = DocRef::decode(&pair.value)
                .map_err(|error| BackupError::Corrupt(format!("invalid DocRef: {error}")))?;
            let Some(collection) = self.scope.by_short_id(doc_ref.collection_short_id) else {
                continue;
            };
            if !(self.wants)(collection) {
                continue;
            }
            let doc_id =
                String::from_utf8_lossy(&pair.key[self.pages.prefix().len()..]).into_owned();
            let own =
                crate::docid::map::get_doc_id(&self.systemstore, doc_ref.doc_short_id).await?;
            if own.as_deref() != Some(doc_id.as_str()) {
                continue;
            }
            return Ok(Some(Doc {
                doc_id,
                short_id: doc_ref.doc_short_id,
                collection,
            }));
        }
    }
}

/// Every covered collection.
pub(super) fn every(_: &Covered) -> bool {
    true
}

/// The chunk collections.
pub(super) fn chunks(collection: &Covered) -> bool {
    collection.chunk
}

/// The collections that are not chunk collections.
pub(super) fn others(collection: &Covered) -> bool {
    !collection.chunk
}

/// A document's live heads, from its head set's one point read.
pub(super) async fn heads(headstore: &NamespaceView, short_id: u64) -> crate::Result<Vec<Cid>> {
    let set = crate::block::heads::document::load(headstore, short_id).await?;
    Ok(crate::block::heads::document::live_cids(&set))
}
