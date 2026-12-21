//! A prefix scan of one of the export's snapshot stores, read a bounded page
//! at a time.
//!
//! The iterator is a boxed snapshot iterator the scan owns, borrowing
//! nothing, so the export holds it across its yields: each page reads on
//! from where the last stopped, in the one snapshot.

use std::collections::VecDeque;

use datastore::NamespaceView;
use storage::corekv::{IterOptions, Iterator, KvPair};

/// How many entries one page reads.
const PAGE_ENTRIES: usize = 256;
/// How many bytes of entries one page reads.
const PAGE_BYTES: usize = 64 << 10;

/// The entries under one prefix, in key order.
pub(super) struct Pages {
    store: NamespaceView,
    prefix: Vec<u8>,
    keys_only: bool,
    iter: Option<Box<dyn Iterator>>,
    page: VecDeque<KvPair>,
    more: bool,
}

impl Pages {
    /// The entries of `store` under `prefix`.
    pub fn new(store: NamespaceView, prefix: Vec<u8>) -> Self {
        Self {
            store,
            prefix,
            keys_only: false,
            iter: None,
            page: VecDeque::new(),
            more: true,
        }
    }

    /// Their keys only.
    pub fn keys_only(mut self) -> Self {
        self.keys_only = true;
        self
    }

    /// The prefix the scan reads under.
    pub fn prefix(&self) -> &[u8] {
        &self.prefix
    }

    /// The next entry, `None` after the last.
    pub async fn next(&mut self) -> crate::Result<Option<KvPair>> {
        loop {
            if let Some(pair) = self.page.pop_front() {
                return Ok(Some(pair));
            }
            if !self.more {
                if let Some(mut iter) = self.iter.take() {
                    iter.close().await?;
                }
                return Ok(None);
            }
            if self.iter.is_none() {
                let options = IterOptions::new()
                    .with_prefix(self.prefix.clone())
                    .with_keys_only(self.keys_only);
                self.iter = Some(self.store.iterator(options).await?);
            }
            let Some(iter) = self.iter.as_mut() else {
                return Ok(None);
            };
            let mut page = Vec::with_capacity(PAGE_ENTRIES);
            self.more = iter.next_page(PAGE_ENTRIES, PAGE_BYTES, &mut page).await?;
            self.page.extend(page);
        }
    }
}
