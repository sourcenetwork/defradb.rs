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
use crate::writer::keep;

impl<'n> FileTree<'n> {
    /// Renames or moves the entry at `from` to the path `to`. What is below it comes along.
    pub async fn rename(&self, from: &str, to: &str) -> Result<Entry> {
        let Some(entry) = self.find(from).await? else {
            return Err(Error::IntoItself("/".to_string()));
        };
        let (parent, name) = self.place(to).await?;
        let txn = self.scope.clone().new_txn(false).await?;
        let named = rows::named(&txn, &self.collection, &parent, &name).await;
        let (txn, named) = keep(txn, named).await?;
        if named.iter().any(|other| other.id != entry.id) {
            let _ = txn.discard().await;
            return Err(Error::Exists(to.to_string()));
        }
        if named.iter().any(|same| same.id == entry.id) {
            let _ = txn.discard().await;
            return Ok(entry);
        }
        // The shown folder of a ring is not in its stored parent, so this comes first.
        let txn = self.refuse_into_itself(txn, &entry, &parent, from).await?;
        let txn = if parent == entry.parent {
            txn
        } else {
            self.untangle(txn, &entry).await?
        };
        let input = json!({ "name": name, "parent": parent });
        let updated = rows::update(&txn, &self.collection, &entry.id, input).await;
        let (txn, updated) = keep(txn, updated).await?;
        txn.commit().await?;
        Ok(updated)
    }

    /// Makes a file at `to` with the content of the file at `from`.
    pub async fn copy(&self, from: &str, to: &str) -> Result<Entry> {
        let source = self.file(from).await?;
        let (parent, name) = self.place(to).await?;
        let txn = self.scope.clone().new_txn(false).await?;
        let named = rows::named(&txn, &self.collection, &parent, &name).await;
        let (txn, named) = keep(txn, named).await?;
        if !named.is_empty() {
            let _ = txn.discard().await;
            return Err(Error::Exists(to.to_string()));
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
        let Some(entry) = self.find(path).await? else {
            return Err(Error::NotEmpty("/".to_string()));
        };
        let mut txn = self.scope.clone().new_txn(false).await?;
        if entry.folder {
            let below = rows::below(&txn, &self.collection, std::slice::from_ref(&entry.id)).await;
            let (kept, below) = keep(txn, below).await?;
            if !below.is_empty() {
                let _ = kept.discard().await;
                return Err(Error::NotEmpty(path.to_string()));
            }
            txn = kept;
        }
        let deleted = rows::delete(&txn, &self.collection, &entry.id).await;
        let (txn, ()) = keep(txn, deleted).await?;
        txn.commit().await?;
        Ok(())
    }

    /// Removes a file, or a folder with all that is below it, or nothing.
    pub async fn remove_all(&self, path: &str) -> Result<()> {
        let Some(entry) = self.find(path).await? else {
            return Err(Error::NotEmpty("/".to_string()));
        };
        let mut txn = self.scope.clone().new_txn(false).await?;
        let mut seen: RapidHashSet<String> = RapidHashSet::new();
        seen.insert(entry.id.clone());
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
            let deleted = rows::delete(&txn, &self.collection, id).await;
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
            let _ = txn.discard().await;
            return Err(Error::IntoItself(from.to_string()));
        }
        Ok(txn)
    }

    /// Writes the shown folder of a ring the entry is in to the top.
    async fn untangle<'x>(&self, txn: TxnNode<'x>, entry: &Entry) -> Result<TxnNode<'x>> {
        if !entry.folder {
            return Ok(txn);
        }
        let up = self.walk(&txn, &entry.id).await;
        let (txn, (way, closed)) = keep(txn, up).await?;
        let Some(closed) = closed else {
            return Ok(txn);
        };
        let ring = way.ring(&closed);
        if !ring.iter().any(|seen| seen == &entry.id) {
            return Ok(txn);
        }
        let Some(stray) = stray_of(ring) else {
            return Ok(txn);
        };
        if stray == &entry.id {
            return Ok(txn);
        }
        let input = json!({ "parent": "" });
        let updated = rows::update(&txn, &self.collection, stray, input).await;
        let (txn, _shown) = keep(txn, updated).await?;
        Ok(txn)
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
