//! Setting and removing many entries in one pass: each level's changes are
//! taken in key order, and every chunk they reach is cut again once, however
//! many of them fall in it.
//!
//! A window starts at a chunk a change falls in and ends where an old chunk
//! ends with nothing open and the next change lies beyond it, so what follows
//! starts from a closed chunk, as it did before. The windows and the chunks
//! kept between them are then the cut of the whole level
//! (`ProllyTree.cuts_refine`), level by level up to the root
//! (`ProllyTree.batch_root`).

use std::{collections::VecDeque, sync::Arc};

use crate::{
    chunk::Chunker,
    edit::{seek_after, seek_at_least},
    error::{Error, Result},
    node::{Item, Node},
    store::Store,
    tree::{child, load, raise, Tree},
};

/// A run of a level's items, by its first and last keys, and what replaces it.
struct Change {
    low: Vec<u8>,
    high: Vec<u8>,
    items: Vec<Item>,
}

impl Tree {
    /// Sets each key to its value, or removes it where that is `None`. The
    /// keys are given in ascending order, each once; any other order is
    /// [`Error::Unsorted`]. The tree is the one [`insert`](Self::insert) and
    /// [`remove`](Self::remove) would give, one key at a time.
    pub async fn apply<S, I>(&mut self, store: &mut S, changes: I) -> Result<()>
    where
        S: Store,
        I: IntoIterator<Item = (Vec<u8>, Option<Vec<u8>>)>,
    {
        let target = self.target.get();
        let mut pending: VecDeque<Change> = changes
            .into_iter()
            .map(|(key, value)| Change {
                low: key.clone(),
                high: key.clone(),
                items: value.map(|value| Item { key, value }).into_iter().collect(),
            })
            .collect();
        if pending
            .iter()
            .zip(pending.iter().skip(1))
            .any(|(one, next)| one.low >= next.low)
        {
            return Err(Error::Unsorted);
        }
        if pending.is_empty() {
            return Ok(());
        }
        let Some(root_hash) = self.root else {
            let items = pending
                .into_iter()
                .flat_map(|change| change.items)
                .collect();
            self.root = raise(store, items, 0, target).await?;
            return Ok(());
        };
        let root = load(store, &root_hash).await?;
        for level in 0..root.level {
            let mut above = VecDeque::new();
            while let Some(first) = pending.front() {
                let start = seek_at_least(store, &root, level, &first.low).await?;
                above.push_back(rewrite_window(store, &root, start, &mut pending, target).await?);
            }
            pending = above;
        }
        let mut items = Vec::with_capacity(root.items.len());
        let mut merge = Merge::default();
        merge.chunk(&root.items, &mut pending, |item| items.push(item));
        merge.rest(&mut pending, |item| items.push(item));
        self.root = raise(store, items, root.level, target).await?;
        Ok(())
    }
}

/// Re-cuts a level from `start`, the chunk the first pending change starts in,
/// taking every change the cut reaches, until it ends an old chunk with nothing open
/// and no change left inside it. The chunks it cut are the change to the level
/// above.
async fn rewrite_window<S>(
    store: &mut S,
    root: &Arc<Node>,
    start: Arc<Node>,
    pending: &mut VecDeque<Change>,
    target: u32,
) -> Result<Change>
where
    S: Store,
{
    let level = start.level;
    let mut node = start;
    let low = node.last_key().to_vec();
    let mut chunker = Chunker::new(target);
    let mut merge = Merge::default();
    let high = loop {
        merge.chunk(&node.items, pending, |item| chunker.push(item));
        let last = node.last_key().to_vec();
        if merge.replaced.is_none() && chunker.is_closed() && pending.is_empty() {
            break last;
        }
        let Some(next) = seek_after(store, root, level, &last).await? else {
            merge.rest(pending, |item| chunker.push(item));
            break last;
        };
        if merge.replaced.is_none() && chunker.is_closed() {
            break last;
        }
        node = next;
    };
    let chunks = chunker.finish();
    let mut items = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        items.push(child(store, level, chunk).await?);
    }
    Ok(Change { low, high, items })
}

/// Merges changes into a level's old items, chunk after chunk.
#[derive(Default)]
struct Merge {
    /// The last key of the run being replaced, while it goes on past the
    /// chunks merged so far.
    replaced: Option<Vec<u8>>,
}

impl Merge {
    /// Gives `push` the items of one old chunk with the changes that start at
    /// or before its last key made to them.
    fn chunk<F>(&mut self, old: &[Item], pending: &mut VecDeque<Change>, mut push: F)
    where
        F: FnMut(Item),
    {
        for item in old {
            loop {
                if let Some(high) = &self.replaced {
                    if item.key <= *high {
                        break;
                    }
                    self.replaced = None;
                }
                let Some(change) = pending.pop_front_if(|change| change.low <= item.key) else {
                    break;
                };
                change.items.into_iter().for_each(&mut push);
                self.replaced = Some(change.high);
            }
            if self.replaced.is_none() {
                push(item.clone());
            }
        }
        let last = old.last().map(|item| &item.key);
        if self
            .replaced
            .as_ref()
            .is_some_and(|high| Some(high) <= last)
        {
            self.replaced = None;
        }
    }

    /// Gives `push` the changes that start after every old item.
    fn rest<F>(&mut self, pending: &mut VecDeque<Change>, push: F)
    where
        F: FnMut(Item),
    {
        pending
            .drain(..)
            .flat_map(|change| change.items)
            .for_each(push);
    }
}
