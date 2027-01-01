//! Entries moved, copied and removed, and the ones no way from the top leads to.
//!
//! Model: `proofs/tla/FileTreeMoves.tla`.

use defra_node::TxnNode;
use rapidhash::{HashSetExt, RapidHashSet};
use serde_json::{json, Map};

use crate::error::{Error, Result};
use crate::rows;
use crate::strays::{stray_of, Step, WayUp};
use crate::tree::{Entry, FileTree};
use crate::writer::{keep, refuse};

impl<'n> FileTree<'n> {
    /// Renames or moves the entry at `from` to the path `to`. What is below it comes along.
    pub async fn rename(&self, from: &str, to: &str) -> Result<Entry> {
        let txn = self.scope.clone().new_txn(false).await?;
        let found = self.find_in(&txn, from).await;
        let (txn, found) = keep(txn, found).await?;
        let Some(entry) = found else {
            return refuse(txn, Error::TheTop(from.to_string())).await;
        };
        let placed = self.place(&txn, to).await;
        let (txn, (parent, name)) = keep(txn, placed).await?;
        let named = rows::named(&txn, &self.collection, &parent, &name).await;
        let (txn, named) = keep(txn, named).await?;
        // Of several entries with this name the path shows the one with the smallest ID.
        match named.iter().map(|taken| &taken.id).min() {
            Some(shown) if *shown == entry.id => {
                let _ = txn.discard().await;
                return Ok(entry);
            }
            Some(_) => return refuse(txn, Error::Exists(to.to_string())).await,
            None => {}
        }
        // The shown folder of a ring is not in its stored parent, so this comes first.
        let txn = self.refuse_into_itself(txn, &entry, &parent, from).await?;
        let txn = if parent == entry.parent {
            txn
        } else {
            self.untangle(txn, &entry).await?
        };
        let input = json!({ "name": name, "parent": parent });
        let updated = rows::update(&txn, &self.collection, &entry.id, input)
            .await
            .and_then(|entry| entry.ok_or_else(|| Error::NoEntry(from.to_string())));
        let (txn, updated) = keep(txn, updated).await?;
        txn.commit().await?;
        Ok(updated)
    }

    /// Makes a file at `to` with the content of the file at `from`.
    pub async fn copy(&self, from: &str, to: &str) -> Result<Entry> {
        let txn = self.scope.clone().new_txn(false).await?;
        let source = self.file(&txn, from).await;
        let (txn, source) = keep(txn, source).await?;
        let placed = self.place(&txn, to).await;
        let (txn, (parent, name)) = keep(txn, placed).await?;
        let named = rows::named(&txn, &self.collection, &parent, &name).await;
        let (txn, named) = keep(txn, named).await?;
        if !named.is_empty() {
            return refuse(txn, Error::Exists(to.to_string())).await;
        }
        let mut input = Map::from_iter([
            ("name".to_string(), json!(name)),
            ("parent".to_string(), json!(parent)),
            ("folder".to_string(), json!(false)),
        ]);
        if let Some(content) = source.content {
            input.insert(
                "content".to_string(),
                json!({ "hash": content.hash, "size": content.size }),
            );
        }
        let added = rows::add(&txn, &self.collection, input).await;
        let (txn, entry) = keep(txn, added).await?;
        txn.commit().await?;
        Ok(entry)
    }

    /// Removes a file, or a folder with nothing in it.
    pub async fn remove(&self, path: &str) -> Result<()> {
        let txn = self.scope.clone().new_txn(false).await?;
        let found = self.find_in(&txn, path).await;
        let (mut txn, found) = keep(txn, found).await?;
        let Some(entry) = found else {
            return refuse(txn, Error::TheTop(path.to_string())).await;
        };
        if entry.folder {
            let below = rows::below(&txn, &self.collection, std::slice::from_ref(&entry.id)).await;
            let (kept, below) = keep(txn, below).await?;
            let above = self.stray_above(&kept, &entry).await;
            let (kept, above) = keep(kept, above).await?;
            if below.iter().any(|child| Some(&child.id) != above.as_ref()) {
                return refuse(kept, Error::NotEmpty(path.to_string())).await;
            }
            txn = kept;
        }
        let deleted = rows::delete(&txn, &self.collection, &entry.id)
            .await
            .and_then(|deleted| {
                deleted
                    .then_some(())
                    .ok_or_else(|| Error::NoEntry(path.to_string()))
            });
        let (txn, ()) = keep(txn, deleted).await?;
        txn.commit().await?;
        Ok(())
    }

    /// Removes a file, or a folder with all that is below it, or nothing.
    pub async fn remove_all(&self, path: &str) -> Result<()> {
        let txn = self.scope.clone().new_txn(false).await?;
        let found = self.find_in(&txn, path).await;
        let (mut txn, found) = keep(txn, found).await?;
        let Some(entry) = found else {
            return refuse(txn, Error::TheTop(path.to_string())).await;
        };
        let above = self.stray_above(&txn, &entry).await;
        let (kept, above) = keep(txn, above).await?;
        txn = kept;
        let mut seen: RapidHashSet<String> = RapidHashSet::new();
        seen.insert(entry.id.clone());
        seen.extend(above);
        let mut ordered = vec![entry.id.clone()];
        let mut level = ordered.clone();
        while !level.is_empty() {
            let below = rows::below(&txn, &self.collection, &level).await;
            let (kept, below) = keep(txn, below).await?;
            txn = kept;
            let mut next = Vec::new();
            for child in below {
                if seen.insert(child.id.clone()) {
                    next.push(child.id.clone());
                    ordered.push(child.id);
                }
            }
            level = next;
        }
        for id in ordered.iter().rev() {
            let deleted = rows::delete(&txn, &self.collection, id)
                .await
                .and_then(|deleted| {
                    deleted
                        .then_some(())
                        .ok_or_else(|| Error::NoEntry(path.to_string()))
                });
            let (kept, ()) = keep(txn, deleted).await?;
            txn = kept;
        }
        txn.commit().await?;
        Ok(())
    }

    /// The entries no way from the top leads to. Reads the names and parents of the whole tree.
    pub async fn strays(&self) -> Result<Vec<Entry>> {
        let places = rows::places(&self.scope, &self.collection).await?;
        let ids = crate::strays::strays(&places);
        let mut entries = Vec::new();
        for id in ids {
            let found = rows::by_id(&self.scope, &self.collection, &id).await?;
            if let Some(entry) = found {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Refuses a move of a folder into itself or below it, as the tree is shown.
    async fn refuse_into_itself<'x>(
        &self,
        txn: TxnNode<'x>,
        entry: &Entry,
        parent: &str,
        from: &str,
    ) -> Result<TxnNode<'x>> {
        if !entry.folder {
            return Ok(txn);
        }
        let up = self.walk(&txn, parent).await;
        let (txn, (way, closed)) = keep(txn, up).await?;
        let above = match &closed {
            Some(at) => match stray_of(way.ring(at)) {
                Some(stray) => {
                    let ids = way.ids();
                    let with = ids
                        .iter()
                        .position(|seen| seen == stray)
                        .map_or(ids.len(), |at| at + 1);
                    &ids[..with]
                }
                None => way.ids(),
            },
            None => way.ids(),
        };
        if above.iter().any(|seen| seen == &entry.id) {
            return refuse(txn, Error::IntoItself(from.to_string())).await;
        }
        Ok(txn)
    }

    /// Writes the shown folder of a ring the entry is in to the top.
    async fn untangle<'x>(&self, txn: TxnNode<'x>, entry: &Entry) -> Result<TxnNode<'x>> {
        let above = self.stray_above(&txn, entry).await;
        let (txn, above) = keep(txn, above).await?;
        let Some(stray) = above else {
            return Ok(txn);
        };
        let input = json!({ "parent": "" });
        let updated = rows::update(&txn, &self.collection, &stray, input)
            .await
            .and_then(|entry| entry.ok_or_else(|| Error::NoEntry(stray.to_string())));
        let (txn, _shown) = keep(txn, updated).await?;
        Ok(txn)
    }

    /// The stray of the ring `entry` is in. It is shown above `entry`, though its parents
    /// lead to `entry` too.
    async fn stray_above(&self, txn: &TxnNode<'_>, entry: &Entry) -> Result<Option<String>> {
        if !entry.folder {
            return Ok(None);
        }
        let (way, closed) = self.walk(txn, &entry.id).await?;
        let Some(closed) = closed else {
            return Ok(None);
        };
        let ring = way.ring(&closed);
        if !ring.iter().any(|seen| seen == &entry.id) {
            return Ok(None);
        }
        Ok(stray_of(ring).filter(|stray| **stray != entry.id).cloned())
    }

    /// The way up from `start` by parents, and the folder a ring closed on.
    async fn walk(&self, txn: &TxnNode<'_>, start: &str) -> Result<(WayUp, Option<String>)> {
        let mut way = WayUp::default();
        let mut closed = None;
        let mut at = start.to_string();
        while !at.is_empty() {
            if way.arrive(&at) == Step::Ring {
                closed = Some(at);
                break;
            }
            match rows::by_id(txn, &self.collection, &at).await? {
                Some(entry) => at = entry.parent,
                None => break,
            }
        }
        Ok((way, closed))
    }
}
