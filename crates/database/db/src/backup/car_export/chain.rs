//! The parent of an incremental export (`defra.backup.car.incremental`): the
//! chain's headers, and its files' document and collection entries, one entry
//! at a time.
//!
//! A file holds an entry only for the documents it changed, so a document's
//! state along the chain is the last entry for it. The export merge-joins its
//! own scan against the chain's files, one cursor per file: a document whose
//! heads now equal the chain's last entry for it is unchanged, and its blocks
//! are the chain's. Every header is checked before the file's first byte.
//!
//! The caller streams a file's entries as it wrote them: the chunk
//! collections' documents, then the others, each in DocID order, then the
//! collections — the CLI and FFI reading the files, a test holding them. The
//! merge holds one entry a file, never the chain; the collection entries are
//! read apart from it, as many as there are collections.

use car::{BackupKind, DocRecord};
use cid::Cid;
use rapidhash::{RapidHashMap, RapidHashSet};
use std::sync::Arc;

use crate::backup::{BackupError, ChainCollections, ChainError, ChainOrder};

/// One parent file's header, as its trailer CID and the fields an incremental
/// is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainHeader {
    /// The trailer CID: what this file's successors name it by.
    pub trailer: Cid,
    /// Whether the file is full or incremental.
    pub kind: BackupKind,
    /// The trailer CIDs this file builds on, full backup first.
    pub parents: Vec<Cid>,
    /// The collections chosen, empty for every collection.
    pub collections: Vec<String>,
    /// The peer ID of the node that made the file.
    pub node: String,
}

impl ChainHeader {
    /// A header as a file's own header holds it.
    pub fn new(
        trailer: Cid,
        kind: BackupKind,
        parents: Vec<Cid>,
        collections: Vec<String>,
        node: String,
    ) -> Self {
        Self {
            trailer,
            kind,
            parents,
            collections,
            node,
        }
    }
}

/// One entry of a file's stream, in the order [`ChainDocs::next`] yields.
#[derive(Debug, Clone)]
pub enum ChainEntry {
    /// A document's entry: its genesis, collection and heads.
    Doc(DocRecord),
    /// A `@branchable` collection's entry.
    Coll { collection_id: Cid, heads: Vec<Cid> },
}

/// Where the export reads a file's entries, one at a time, documents in DocID
/// order and then the collections, as the format writes them. The export owns
/// it while it runs, so it takes `&mut self`: no lock, no shared state.
#[async_trait::async_trait]
pub trait ChainDocs: Send {
    /// The next entry, `None` after the last.
    async fn next(&mut self) -> crate::Result<Option<ChainEntry>>;
}

/// Where one file's entries come from: a file or a spool, opened as many
/// times as the export needs, one pass a call (the collections, then each
/// document part), so a source opens it three times.
pub trait ChainSource: Send + Sync {
    /// The file's entries, from the start, one at a time.
    fn docs(&self) -> Box<dyn ChainDocs>;
}

/// The chain an incremental is taken against: every header, and one source of
/// entries per file, in the same order.
#[derive(Clone)]
pub struct ChainInput {
    /// Each file's header, in order.
    pub headers: Vec<ChainHeader>,
    /// Each file's entries, in the order of `headers`: the last entry for a
    /// document along them is its state.
    pub sources: Vec<Arc<dyn ChainSource>>,
}

impl std::fmt::Debug for ChainInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainInput")
            .field("files", &self.headers.len())
            .finish_non_exhaustive()
    }
}

impl ChainInput {
    /// A chain over `headers`, whose files' entries `sources` open, one per
    /// file and in the same order.
    pub fn new(headers: Vec<ChainHeader>, sources: Vec<Arc<dyn ChainSource>>) -> Self {
        Self { headers, sources }
    }

    /// The trailer CIDs the incremental's header names, full backup first.
    pub fn trailers(&self) -> Vec<Cid> {
        self.headers.iter().map(|header| header.trailer).collect()
    }
}

/// The chain checked against what the export covers, and its entries.
pub(super) struct Chain {
    /// The trailer CIDs the incremental names, full backup first.
    pub trailers: Vec<Cid>,
    /// Each file's entries, opened as the export needs them.
    pub sources: Vec<Arc<dyn ChainSource>>,
    /// The chain's heads for each `@branchable` collection, read before the
    /// documents: small, one entry a collection.
    colls: RapidHashMap<Cid, Vec<Cid>>,
}

/// Checks the chain's `headers`, in order, against the export's `collections`
/// and `node`: the first file a full backup with no parents, every later one an
/// incremental whose parents are exactly the files before it, every file from
/// this node and covering the export's collections.
///
/// Only headers are read: every refusal comes before the export's first byte.
pub(super) fn check(
    input: &ChainInput,
    collections: &[String],
    node: &str,
) -> crate::Result<Chain> {
    if input.headers.is_empty() {
        return Err(
            BackupError::Corrupt("an incremental backup names no parent".to_owned()).into(),
        );
    }
    if input.sources.len() != input.headers.len() {
        // One source a file: a body whose marks do not match its headers
        // would read a file's entries as the next's.
        return Err(BackupError::Corrupt(format!(
            "an incremental backup names {} parents but its body holds {} files",
            input.headers.len(),
            input.sources.len()
        ))
        .into());
    }
    // The collections an export covers are a set: `-c Author -c Book` and
    // `-c Book -c Author` cover the same ones, and a header records them as
    // given (`defra.backup.car.incremental`).
    let covered = normalized(collections.iter().map(String::as_str));
    for (position, header) in input.headers.iter().enumerate() {
        if position == 0 {
            if header.kind != BackupKind::Full || !header.parents.is_empty() {
                return Err(BackupError::Chain(ChainError::FirstIncremental).into());
            }
            if normalized(header.collections.iter().map(String::as_str)) != covered {
                return Err(BackupError::CollectionsMismatch.into());
            }
        } else {
            if header.kind != BackupKind::Incremental {
                return Err(BackupError::Chain(ChainError::LaterFull(position)).into());
            }
            let expected: Vec<Cid> = input.headers[..position]
                .iter()
                .map(|file| file.trailer)
                .collect();
            if header.parents != expected {
                return Err(BackupError::Chain(ChainError::Order(ChainOrder {
                    position,
                    names: header.parents.clone(),
                    expected,
                }))
                .into());
            }
            if normalized(header.collections.iter().map(String::as_str))
                != normalized(input.headers[0].collections.iter().map(String::as_str))
            {
                return Err(
                    BackupError::Chain(ChainError::Collections(ChainCollections {
                        position,
                        covered: header.collections.clone(),
                        base: input.headers[0].collections.clone(),
                    }))
                    .into(),
                );
            }
        }
        if header.node != node {
            // An export's own refusal, which names no path
            // (`defra.backup.car.incremental.parent`); a check of files names
            // the file (`defra.backup.car.verify.chain`).
            return Err(BackupError::ParentNode.into());
        }
    }
    Ok(Chain {
        trailers: input.trailers(),
        sources: input.sources.clone(),
        colls: RapidHashMap::default(),
    })
}

impl Chain {
    /// Reads every file's `@branchable` collection entries, oldest first, a
    /// later file's entry for a collection winning: bounded by the number of
    /// collections, not their files.
    pub(super) async fn read_collections(&mut self) -> crate::Result<()> {
        for source in &self.sources {
            let mut docs = source.docs();
            while let Some(entry) = docs.next().await? {
                if let ChainEntry::Coll {
                    collection_id,
                    heads,
                } = entry
                {
                    self.colls.insert(collection_id, heads);
                }
            }
        }
        Ok(())
    }

    /// The chain's collection entries, by collection ID.
    pub(super) fn collections(&self) -> &RapidHashMap<Cid, Vec<Cid>> {
        &self.colls
    }
}

/// The chain's entries merged against the export's own document scan: one
/// cursor a file, each in DocID order, the last file's entry for a document
/// winning (`defra.backup.car.incremental.contents`). A view reads one part's
/// collections, since a file writes the chunk documents before the others.
pub(super) struct ChainView {
    docs: Merge,
    /// The next document entry the merge holds.
    peeked_doc: Option<(String, DocRecord)>,
}

impl ChainView {
    /// A view over every file's entries for the collections `collections`
    /// names.
    ///
    /// A file writes the chunk collections' documents first and the others
    /// after (`defra.backup.car.format.order`), so its DocIDs do not ascend
    /// across the two: a view reads the entries of one part's collections only.
    pub(super) fn new(chain: &Chain, collections: RapidHashSet<Cid>) -> Self {
        Self {
            docs: merged(&chain.sources, collections),
            peeked_doc: None,
        }
    }

    /// The next parent-only document entry before `doc_id`, one at a time: the
    /// chain holds the document and the node no longer does, it having been
    /// purged (`defra.backup.car.incremental.contents`). A document the chain
    /// already names with no heads is passed over.
    pub(super) async fn purged_before(
        &mut self,
        doc_id: &str,
    ) -> crate::Result<Option<(String, DocRecord)>> {
        loop {
            if self.peeked_doc.is_none() {
                self.peeked_doc = self.read_doc().await?;
            }
            let Some((peeked, _)) = &self.peeked_doc else {
                return Ok(None);
            };
            match peeked.as_str().cmp(doc_id) {
                std::cmp::Ordering::Less => {
                    let (doc_id, record) = self.peeked_doc.take().expect("the peeked entry");
                    if !record.heads.is_empty() {
                        return Ok(Some((doc_id, record)));
                    }
                }
                std::cmp::Ordering::Equal => return Ok(None),
                std::cmp::Ordering::Greater => return Ok(None),
            }
        }
    }

    /// The chain's entry for the document `doc_id`, when the export's scan has
    /// reached it: the heads it names, and the genesis its entry gives.
    ///
    /// The export calls this in its own DocID order, after draining the
    /// parent-only entries before `doc_id` with [`Self::purged_before`].
    pub(super) async fn doc(&mut self, doc_id: &str) -> crate::Result<Option<DocRecord>> {
        if self.peeked_doc.is_none() {
            self.peeked_doc = self.read_doc().await?;
        }
        let Some((peeked, record)) = &self.peeked_doc else {
            return Ok(None);
        };
        match peeked.as_str().cmp(doc_id) {
            std::cmp::Ordering::Equal => Ok(Some(record.clone())),
            _ => Ok(None),
        }
    }

    /// The next parent-only document entry after the last document, one at a
    /// time: the chain holds it and the node no longer does. A document the
    /// chain already names with no heads is passed over.
    pub(super) async fn next_tail_purged(&mut self) -> crate::Result<Option<(String, DocRecord)>> {
        if self.peeked_doc.is_none() {
            self.peeked_doc = self.read_doc().await?;
        }
        while let Some((doc_id, record)) = self.peeked_doc.take() {
            if !record.heads.is_empty() {
                return Ok(Some((doc_id, record)));
            }
            self.peeked_doc = self.read_doc().await?;
        }
        Ok(None)
    }

    /// Moves past the document `doc_id` once the export has written it.
    pub(super) fn advance_doc(&mut self, doc_id: &str) {
        if self
            .peeked_doc
            .as_ref()
            .is_some_and(|(peeked, _)| peeked == doc_id)
        {
            self.peeked_doc = None;
        }
    }

    /// The next document entry, with its DocID.
    async fn read_doc(&mut self) -> crate::Result<Option<(String, DocRecord)>> {
        self.docs.next().await
    }
}

/// A file's document entries and where they stand: one cursor a file.
struct Cursor {
    docs: Box<dyn ChainDocs>,
    /// The entry the cursor holds, with its DocID, read ahead of the merge.
    held: Option<(String, DocRecord)>,
    /// The collections this view reads the documents of.
    collections: Arc<RapidHashSet<Cid>>,
}

impl Cursor {
    /// Reads the cursor's next document entry of this view's part, collection
    /// entries and the other part's documents passed over
    /// (`Chain::read_collections` reads the collections).
    async fn fill(&mut self) -> crate::Result<()> {
        while self.held.is_none() {
            match self.docs.next().await? {
                Some(ChainEntry::Doc(doc)) => {
                    if !self.collections.contains(&doc.collection_id) {
                        continue;
                    }
                    let doc_id = doc
                        .doc_id
                        .clone()
                        .unwrap_or_else(|| crate::block::builder::derive_doc_id(&doc.genesis));
                    self.held = Some((doc_id, doc));
                }
                Some(_) => {}
                None => return Ok(()),
            }
        }
        Ok(())
    }
}

/// A k-way merge over a chain's files, each streamed in DocID order: the
/// smallest DocID the cursors hold is taken, every cursor holding it yields its
/// entry, and the last file's is the one kept. One cursor a file, one entry
/// each, never a file's entries. Only the documents of the given collections
/// are read: a file writes the chunk documents before the others, so one part
/// is in DocID order and the two together are not.
struct Merge {
    cursors: Vec<Cursor>,
}

impl Merge {
    fn new(sources: &[Arc<dyn ChainSource>], collections: RapidHashSet<Cid>) -> Self {
        let collections = Arc::new(collections);
        Self {
            cursors: sources
                .iter()
                .map(|source| Cursor {
                    docs: source.docs(),
                    held: None,
                    collections: collections.clone(),
                })
                .collect(),
        }
    }

    /// The DocID and the last file's entry for it, `None` after the last.
    async fn next(&mut self) -> crate::Result<Option<(String, DocRecord)>> {
        for cursor in &mut self.cursors {
            cursor.fill().await?;
        }
        let Some(smallest) = self.smallest() else {
            return Ok(None);
        };
        let Some((doc_id, mut kept)) = self.cursors[smallest].held.take() else {
            return Ok(None);
        };
        // Every file's entry at that DocID is taken, so the cursors move past
        // it: the last file's is the document's state at the chain's end, and
        // an earlier one was superseded by it.
        for (index, cursor) in self.cursors.iter_mut().enumerate() {
            if index == smallest {
                continue;
            }
            // A later file's entry supersedes an earlier one's: `smallest` is
            // the first cursor holding the DocID, so every other is later. One
            // holding another DocID is left alone, for its own turn.
            let same = cursor
                .held
                .as_ref()
                .is_some_and(|(held, _)| held == &doc_id);
            if !same {
                continue;
            }
            if let Some((_, later)) = cursor.held.take() {
                kept = later;
            }
        }
        Ok(Some((doc_id, kept)))
    }

    /// The cursor holding the smallest DocID, `None` when all are exhausted.
    fn smallest(&self) -> Option<usize> {
        (0..self.cursors.len())
            .filter(|&index| self.cursors[index].held.is_some())
            .min_by_key(|&index| {
                self.cursors[index]
                    .held
                    .as_ref()
                    .map(|(doc_id, _)| doc_id.as_str())
            })
    }
}

/// The merge over `sources`, a chain's files in order, of the documents of the
/// collections `collections` names.
fn merged(sources: &[Arc<dyn ChainSource>], collections: RapidHashSet<Cid>) -> Merge {
    Merge::new(sources, collections)
}

/// The collections `names` covers, sorted and each once: a header records them
/// as given, and two exports covering the same ones are the same chain
/// (`defra.backup.car.incremental`).
pub(crate) fn normalized<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut names: Vec<&str> = names.collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Whether two head sets are the same: order-free, each block once, and a
/// repeat in either not counting as a different head. A parent's entry is
/// untrusted, so one naming a head twice is not the same as one naming two
/// (`defra.backup.car.incremental.contents`).
pub(super) fn same_heads(left: &[Cid], right: &[Cid]) -> bool {
    let left: RapidHashSet<&Cid> = left.iter().collect();
    let right: RapidHashSet<&Cid> = right.iter().collect();
    left == right
}

#[cfg(test)]
mod tests {
    use cid::multihash::Multihash;
    use sha2::Digest as _;

    use super::*;

    /// A file of entries held in memory.
    struct Held {
        entries: Vec<ChainEntry>,
    }

    #[async_trait::async_trait]
    impl ChainDocs for Held {
        async fn next(&mut self) -> crate::Result<Option<ChainEntry>> {
            Ok(self.entries.pop())
        }
    }

    impl ChainSource for Held {
        fn docs(&self) -> Box<dyn ChainDocs> {
            Box::new(Held {
                entries: self.entries.clone(),
            })
        }
    }

    /// A parent's entry is untrusted, so a head it names twice is one head:
    /// the entry is the same as one naming that head once, and not the same as
    /// one naming another head as well (`defra.backup.car.incremental.contents`).
    #[test]
    fn a_repeated_head_is_not_a_different_set() {
        assert!(same_heads(&[cid(1), cid(1)], &[cid(1)]));
        assert!(same_heads(&[cid(1)], &[cid(1), cid(1)]));
        assert!(!same_heads(&[cid(1), cid(1)], &[cid(1), cid(2)]));
        assert!(!same_heads(&[cid(1), cid(2)], &[cid(1)]));
        assert!(same_heads(&[cid(1), cid(2)], &[cid(2), cid(1)]));
    }

    /// A parent another node made is refused before the file is written: an
    /// incremental's contents are its own node's state against that file, and
    /// a full backup names none, so the first header's node must be this
    /// export's (`defra.backup.car.incremental.parent`).
    #[test]
    fn a_parent_another_node_made_is_refused() {
        let header = |node: &str, kind: BackupKind, parents: Vec<Cid>| ChainHeader {
            trailer: cid(1),
            kind,
            parents,
            collections: Vec::new(),
            node: node.to_owned(),
        };
        let input = ChainInput {
            headers: vec![header("this-node", BackupKind::Full, Vec::new())],
            sources: vec![Arc::new(held(Vec::new()))],
        };
        assert!(
            check(&input, &[], "another-node").is_err(),
            "a full backup another node made is refused"
        );
        assert!(
            check(&input, &[], "this-node").is_ok(),
            "a full backup this node made is accepted"
        );
    }

    fn cid(seed: u8) -> Cid {
        let digest = sha2::Sha256::digest([seed]);
        Cid::new_v1(
            car::DAG_CBOR_CODEC,
            Multihash::wrap(0x12, &digest).expect("a 32-byte digest"),
        )
    }

    /// The entries of a file, in the DocID order a file is written in:
    /// `Held::next` pops from the back, so the list is reversed first.
    fn held(entries: impl IntoIterator<Item = ChainEntry>) -> Held {
        let mut entries: Vec<ChainEntry> = entries.into_iter().collect();
        entries.sort_by_key(|entry| match entry {
            ChainEntry::Doc(doc) => crate::block::builder::derive_doc_id(&doc.genesis),
            ChainEntry::Coll { .. } => String::new(),
        });
        entries.reverse();
        Held { entries }
    }

    /// One document's entry.
    fn doc(genesis: u8, collection: Cid, head: u8) -> ChainEntry {
        ChainEntry::Doc(DocRecord::new(
            cid(genesis),
            collection,
            vec![cid(head)],
            None,
        ))
    }

    fn source(file: Held) -> Arc<dyn ChainSource> {
        Arc::new(file)
    }

    /// A chain entry buffered by a lookup for an earlier DocID is drained as a
    /// purged document: the export that ends before it never calls `doc` again.
    #[test]
    fn drain_purged_includes_a_buffered_entry() {
        workers::block_on(async {
            let collection = cid(9);
            let sources = vec![source(held([ChainEntry::Doc(DocRecord::new(
                cid(1),
                collection,
                vec![cid(2)],
                Some("b".into()),
            ))]))];
            let chain = Chain {
                trailers: Vec::new(),
                sources,
                colls: RapidHashMap::default(),
            };
            let mut view = ChainView::new(&chain, [collection].into_iter().collect());
            assert!(view.doc("a").await.unwrap().is_none());
            let purged = view.next_tail_purged().await.unwrap();
            let (doc_id, _) = purged.expect("the buffered entry is drained");
            assert_eq!(doc_id, "b");
        })
        .unwrap();
    }

    /// A parent-only entry lower than the current document is yielded one at a
    /// time before the document, never buffered whole the way a later purge
    /// after the unchanged-head shortcut would be skipped.
    #[test]
    fn purged_before_yields_an_earlier_entry_one_at_a_time() {
        workers::block_on(async {
            let collection = cid(9);
            let first = crate::block::builder::derive_doc_id(&cid(1));
            let second = crate::block::builder::derive_doc_id(&cid(2));
            let (low, high) = if first < second { (1, 2) } else { (2, 1) };
            let sources = vec![source(held([
                doc(low, collection, 10),
                doc(high, collection, 20),
            ]))];
            let chain = Chain {
                trailers: Vec::new(),
                sources,
                colls: RapidHashMap::default(),
            };
            let mut view = ChainView::new(&chain, [collection].into_iter().collect());
            let high_id = crate::block::builder::derive_doc_id(&cid(high));
            let purged = view
                .purged_before(&high_id)
                .await
                .unwrap()
                .expect("the earlier entry is yielded");
            assert_eq!(purged.0, crate::block::builder::derive_doc_id(&cid(low)));
            assert!(
                view.doc(&high_id).await.unwrap().is_some(),
                "the later document is still available"
            );
        })
        .unwrap();
    }

    /// A document's state is the last file's entry for it, `none` when no file
    /// names it (`defra.backup.car.incremental.contents`).
    #[test]
    fn the_last_file_naming_a_document_wins() {
        workers::block_on(async {
            let collection = cid(9);
            let sources = vec![
                source(held([doc(1, collection, 10), doc(2, collection, 20)])),
                source(held([doc(2, collection, 21)])),
            ];
            let mut merge = merged(&sources, [collection].into_iter().collect());
            let mut read = Vec::new();
            while let Some((doc_id, doc)) = merge.next().await.unwrap() {
                read.push((doc_id, doc.heads));
            }
            assert_eq!(read.len(), 2, "both documents of the chain are read once");
            for (doc_id, heads) in read {
                let expected = if doc_id == crate::block::builder::derive_doc_id(&cid(1)) {
                    cid(10)
                } else if doc_id == crate::block::builder::derive_doc_id(&cid(2)) {
                    // The second file names it again: its entry wins.
                    cid(21)
                } else {
                    panic!("unexpected document {doc_id}");
                };
                assert_eq!(heads, vec![expected], "the last file's entry wins");
            }
        })
        .unwrap();
    }

    /// A file writes the chunk documents before the others, so a part's view
    /// reads only its own collections' entries; a document of the other part
    /// never disturbs the DocID order the merge relies on.
    #[test]
    fn a_view_reads_only_its_own_part() {
        workers::block_on(async {
            let articles = cid(1);
            let chunks = cid(2);
            let sources = vec![source(held([
                doc(3, chunks, 30),
                doc(4, chunks, 40),
                doc(5, articles, 50),
                doc(6, articles, 60),
            ]))];
            let own: RapidHashSet<Cid> = [articles].into_iter().collect();
            let mut merge = merged(&sources, own);
            let mut read = Vec::new();
            while let Some((_, doc)) = merge.next().await.unwrap() {
                read.push(doc.collection_id);
            }
            assert_eq!(read, vec![articles, articles], "only the part's documents");
        })
        .unwrap();
    }
}
