//! Reads a Blob value from where the caller stands, and fetches ahead of it.

use std::ops::Range;
use std::sync::Arc;

use futures::channel::oneshot;
use pieces::{Entry, PieceList};
use query::blob_handle::BlobHandleBody;
use query::fetcher::{BlobFetch, BlobMissing, BlobSource};
use storage::stores::sealed_range::block_end;

use crate::database::spawn::{spawn_reported, spawn_task};
use crate::error::{Error, Result};
use crate::read::blob_reader::BlobReader;

/// Pieces one fetch asks for. A fetch has four requests under way at most, so a
/// longer read-ahead is split to have more.
const WAVE: usize = 4;

/// Pieces fetched ahead unless the node sets another count.
pub const READ_AHEAD: usize = 4;

/// A reader with a position. Dropping it, or seeking away, ends what it was
/// fetching ahead.
pub struct BlobSeekReader {
    reader: BlobReader,
    position: u64,
    ahead: usize,
    /// Nothing from here on is fetched ahead.
    until: u64,
    /// Known after the first read of a value that had to be fetched.
    list: Option<Arc<PieceList>>,
    window: Window,
    rest: Rest,
}

/// What was opened of a sealed block past the end of a read, for the next one.
#[derive(Default)]
struct Rest {
    start: u64,
    bytes: Vec<u8>,
}

/// The places already asked for ahead of the reader.
#[derive(Default)]
struct Window {
    places: Range<usize>,
    waves: Vec<Wave>,
}

struct Wave {
    end: usize,
    /// Dropping it ends the fetch.
    _stop: oneshot::Sender<()>,
}

impl BlobSeekReader {
    pub fn new(reader: BlobReader) -> Self {
        Self {
            ahead: reader.db.blob_read_ahead(),
            until: reader.size(),
            reader,
            position: 0,
            list: None,
            window: Window::default(),
            rest: Rest::default(),
        }
    }

    /// Keeps `pieces` coming after the one a read ends in, in place of the
    /// node's count; 0 fetches none.
    #[must_use]
    pub fn with_read_ahead(mut self, pieces: usize) -> Self {
        self.ahead = pieces;
        self
    }

    /// Fetches nothing ahead from byte `end` on, for a caller that stops there.
    #[must_use]
    pub fn with_read_ahead_until(mut self, end: u64) -> Self {
        self.until = end.min(self.size());
        self
    }

    pub(crate) fn reader(&self) -> &BlobReader {
        &self.reader
    }

    pub fn size(&self) -> u64 {
        self.reader.size()
    }

    pub fn hash(&self) -> &str {
        self.reader.hash()
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    /// Moves to `position`. A position past the end reads no bytes.
    pub fn seek(&mut self, position: u64) {
        self.position = position;
        let place = self.list.as_ref().and_then(|list| {
            let source = self.source()?;
            place_of(&source, list, position)
        });
        if !place.is_some_and(|place| self.window.follows(place)) {
            self.window = Window::default();
        }
    }

    /// The next bytes, `max` at most and none at the end of the value.
    pub async fn read(&mut self, max: u64) -> Result<Vec<u8>> {
        let bytes = self.take(max).await?;
        if bytes.is_empty() {
            return Ok(bytes);
        }
        self.position += bytes.len() as u64;
        // The read that needs a piece reports what stands in its way.
        if let Err(error) = self.fetch_ahead(self.position - 1).await {
            tracing::debug!(%error, "nothing is fetched ahead of a Blob reader");
        }
        Ok(bytes)
    }

    async fn take(&mut self, max: u64) -> Result<Vec<u8>> {
        if !matches!(self.source(), Some(BlobSource::Sealed(_))) {
            return self.reader.read(self.position, max).await;
        }
        let end = self.position.saturating_add(max).min(self.size());
        let mut bytes = self.rest.between(self.position, end).to_vec();
        let at = self.position + bytes.len() as u64;
        if at < end {
            let stop = block_end(end).min(self.size());
            let mut opened = self.reader.read(at, stop - at).await?;
            self.rest = Rest {
                start: end,
                bytes: opened.split_off(opened.len().min((end - at) as usize)),
            };
            bytes.append(&mut opened);
        }
        Ok(bytes)
    }

    fn source(&self) -> Option<BlobSource> {
        match &self.reader.handle.body {
            BlobHandleBody::Stored(source) => Some(*source),
            BlobHandleBody::Inline(_) => None,
        }
    }

    async fn fetch_ahead(&mut self, last: u64) -> Result<()> {
        let Some(source) = self.source() else {
            return Ok(());
        };
        if self.ahead == 0 {
            return Ok(());
        }
        let Some(supply) = self.reader.db.blob_supply() else {
            return Ok(());
        };
        let list = match &self.list {
            Some(list) => Arc::clone(list),
            None => match self.fetched_list(source).await? {
                Some(list) => Arc::clone(self.list.insert(Arc::new(list))),
                None => {
                    self.ahead = 0;
                    return Ok(());
                }
            },
        };
        let Some(current) = place_of(&source, &list, last) else {
            return Ok(());
        };
        let Some(last_wanted) = place_of(&source, &list, self.until.saturating_sub(1)) else {
            return Ok(());
        };
        let end = (current + 1)
            .saturating_add(self.ahead)
            .min(last_wanted + 1);
        let fresh = self.window.advance(current, end);
        if fresh.is_empty() {
            return Ok(());
        }
        let missing = self.missing(&list, stored_range(&list, fresh)).await?;
        let (name, sealed) = source.name();
        for places in missing.chunks(WAVE) {
            let wanted = BlobFetch {
                doc_id: self.reader.handle.doc_id.clone(),
                field: self.reader.handle.field.clone(),
                source: name.clone(),
                sealed,
                offset: self.position,
                len: 0,
                missing: BlobMissing::Pieces(places.to_vec()),
            };
            let supply = Arc::clone(&supply);
            let (stop, stopped) = oneshot::channel::<()>();
            spawn_task(self.reader.db.pool(), "db::blob_ahead", async move {
                let bring = supply.bring(&wanted);
                futures::future::select(bring, stopped).await;
            });
            self.window.waves.push(Wave {
                end: places.last().map_or(0, |place| place + 1),
                _stop: stop,
            });
        }
        Ok(())
    }

    /// The value's list, or `None` when the document owns the value: then every
    /// piece is here.
    async fn fetched_list(&self, source: BlobSource) -> Result<Option<PieceList>> {
        let db = Arc::clone(&self.reader.db);
        let doc_id = self.reader.handle.doc_id.clone();
        spawn_reported(self.reader.db.pool(), "db::blob_ahead_list", async move {
            let pieces = db.piece_store();
            if !pieces.fetched_list(&doc_id, source.root()).await? {
                return Ok(None);
            }
            Ok(pieces.get_list(source.root()).await?)
        })
        .await
        .map_err(|_| Error::other("the piece list read ended without reporting"))?
    }

    async fn missing(&self, list: &Arc<PieceList>, stored: Range<u64>) -> Result<Vec<usize>> {
        let db = Arc::clone(&self.reader.db);
        let doc_id = self.reader.handle.doc_id.clone();
        let list = Arc::clone(list);
        spawn_reported(
            self.reader.db.pool(),
            "db::blob_ahead_missing",
            async move {
                Ok(db
                    .piece_store()
                    .unfetched(&doc_id, &list, std::slice::from_ref(&stored))
                    .await?)
            },
        )
        .await
        .map_err(|_| Error::other("the piece lookup ended without reporting"))?
    }
}

impl Rest {
    /// The bytes from `position` that are here, none past `end`.
    fn between(&self, position: u64, end: u64) -> &[u8] {
        let place = |at: u64| at.checked_sub(self.start).map(|at| at as usize);
        let (Some(from), Some(to)) = (place(position), place(end)) else {
            return &[];
        };
        self.bytes
            .get(from..to.min(self.bytes.len()))
            .unwrap_or_default()
    }
}

impl Window {
    /// Whether a reader in `place` still wants this window: it is in the piece
    /// before it, or in it.
    fn follows(&self, place: usize) -> bool {
        place + 1 >= self.places.start && place < self.places.end
    }

    /// Moves the window to end at `end` for a reader in `current`, and answers
    /// the places nobody asked for yet.
    fn advance(&mut self, current: usize, end: usize) -> Range<usize> {
        let next = current + 1;
        if next < self.places.start || next > self.places.end {
            *self = Self {
                places: next..next,
                waves: Vec::new(),
            };
        }
        self.waves.retain(|wave| wave.end > current);
        let fresh = self.places.end..end.max(self.places.end);
        self.places = next..fresh.end;
        fresh
    }
}

/// The place in `list` of the last piece a read of plain byte `at` takes.
fn place_of(source: &BlobSource, list: &PieceList, at: u64) -> Option<usize> {
    let stored = source.stored_ranges(at, 1, list.total_len());
    let range = stored.last()?;
    list.range(range.start, range.end - range.start)
        .map(|region| region.to)
}

/// The stored bytes the pieces at `places` hold.
fn stored_range(list: &PieceList, places: Range<usize>) -> Range<u64> {
    let len = |entries: &[Entry]| {
        entries
            .iter()
            .map(|entry| u64::from(entry.len()))
            .sum::<u64>()
    };
    let start = len(&list.entries()[..places.start]);
    start..start + len(&list.entries()[places])
}
