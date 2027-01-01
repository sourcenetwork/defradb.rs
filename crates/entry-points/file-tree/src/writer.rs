//! Files and folders made and changed.

use defra_node::{BlobEdit, BlobSeekReader, BlobStream, TxnNode};
use serde_json::{json, Map};

use crate::error::{Error, Result};
use crate::name;
use crate::rows;
use crate::tree::{Entry, FileTree};

const CONTENT: &str = "content";

/// Takes a file's bytes; the tree shows them once it finishes.
pub struct FileWriter<'n> {
    tree: FileTree<'n>,
    bytes: Bytes,
    target: Target,
}

enum Bytes {
    New(Box<BlobStream>),
    Edit(Box<BlobEdit>),
}

enum Target {
    /// The file `name` in the folder `parent`, whether it is there or not.
    Name {
        path: String,
        parent: String,
        name: String,
    },
    /// The file with this ID, wherever it is by then.
    Id { path: String, id: String },
}

impl<'n> FileTree<'n> {
    /// Makes the folder at `path`.
    pub async fn create_folder(&self, path: &str) -> Result<Entry> {
        let txn = self.scope.clone().new_txn(false).await?;
        let placed = self.place(&txn, path).await;
        let (txn, (parent, name)) = keep(txn, placed).await?;
        let named = rows::named(&txn, &self.collection, &parent, &name).await;
        let (txn, named) = keep(txn, named).await?;
        if !named.is_empty() {
            return refuse(txn, Error::Exists(path.to_string())).await;
        }
        let input = Map::from_iter([
            ("name".to_string(), json!(name)),
            ("parent".to_string(), json!(parent)),
            ("folder".to_string(), json!(true)),
        ]);
        let added = rows::add(&txn, &self.collection, input).await;
        let (txn, entry) = keep(txn, added).await?;
        txn.commit().await?;
        Ok(entry)
    }

    /// Opens a writer for the file at `path`, to be made when there is none.
    pub async fn write(&self, path: &str) -> Result<FileWriter<'n>> {
        let (parent, name) = self.place(&self.scope, path).await?;
        let file = self.child(&self.scope, &parent, &name).await?;
        if file.as_ref().is_some_and(|entry| entry.folder) {
            return Err(Error::NotAFile(path.to_string()));
        }
        let stream = self.scope.write_blob(&self.collection, CONTENT).await?;
        let target = match file {
            Some(entry) => Target::Id {
                path: path.to_string(),
                id: entry.id,
            },
            None => Target::Name {
                path: path.to_string(),
                parent,
                name,
            },
        };
        Ok(FileWriter {
            tree: self.clone(),
            bytes: Bytes::New(Box::new(stream)),
            target,
        })
    }

    /// Opens a writer that keeps the file at `path` up to `at` and from `resume` on.
    pub async fn edit(&self, path: &str, at: u64, resume: u64) -> Result<FileWriter<'n>> {
        let entry = self.file(&self.scope, path).await?;
        let edit = self
            .scope
            .edit_blob(&self.collection, &entry.id, CONTENT, None, at, resume)
            .await?;
        Ok(FileWriter {
            tree: self.clone(),
            bytes: Bytes::Edit(Box::new(edit)),
            target: Target::Id {
                path: path.to_string(),
                id: entry.id,
            },
        })
    }

    /// Opens a reader of the file at `path`.
    pub async fn read(&self, path: &str) -> Result<BlobSeekReader> {
        let entry = self.file(&self.scope, path).await?;
        self.scope
            .read_blob(&self.collection, &entry.id, CONTENT, None)
            .await
            .map_err(Error::from)
    }

    /// The entry at `path`, which must be a file.
    pub(crate) async fn file<N>(&self, node: &N, path: &str) -> Result<Entry>
    where
        N: rows::Runs,
    {
        match self.find_in(node, path).await? {
            Some(entry) if !entry.folder => Ok(entry),
            _ => Err(Error::NotAFile(path.to_string())),
        }
    }

    /// The ID of the folder the last step goes in, and the last step.
    pub(crate) async fn place<N>(&self, node: &N, path: &str) -> Result<(String, String)>
    where
        N: rows::Runs,
    {
        let (start, steps) = name::start(path)?;
        let Some((last, above)) = steps.split_last() else {
            return match start {
                None => Err(Error::Exists("/".to_string())),
                Some(_) => Err(Error::NotAPath(path.to_string())),
            };
        };
        let folder = match start {
            None => format!("/{}", above.join("/")),
            Some(id) if above.is_empty() => id.to_string(),
            Some(id) => format!("{id}/{}", above.join("/")),
        };
        Ok((self.folder(node, &folder).await?, (*last).to_string()))
    }
}

impl FileWriter<'_> {
    /// Adds `chunk` to the file's bytes.
    pub async fn write(&mut self, chunk: Vec<u8>) -> Result<()> {
        match &mut self.bytes {
            Bytes::New(stream) => stream.write(chunk).await?,
            Bytes::Edit(edit) => edit.write(chunk).await?,
        }
        Ok(())
    }

    /// Ends the file's bytes and writes its document.
    pub async fn finish(self) -> Result<Entry> {
        let FileWriter {
            tree,
            bytes,
            target,
        } = self;
        let written = match bytes {
            Bytes::New(stream) => stream.finish().await?,
            Bytes::Edit(edit) => edit.finish().await?,
        };
        let content = json!({
            "hash": written.id.to_cid().to_string(),
            "size": written.id.size(),
        });
        match target {
            Target::Id { path, id } => {
                let txn = tree.scope.clone().new_txn(false).await?;
                let found = rows::by_id(&txn, &tree.collection, &id)
                    .await
                    .and_then(|entry| entry.ok_or_else(|| Error::NoEntry(path.clone())));
                let (txn, _) = keep(txn, found).await?;
                let input = json!({ "content": content });
                let updated = rows::update(&txn, &tree.collection, &id, input)
                    .await
                    .and_then(|entry| entry.ok_or_else(|| Error::NoEntry(path.clone())));
                let (txn, entry) = keep(txn, updated).await?;
                txn.commit().await?;
                Ok(entry)
            }
            Target::Name { path, parent, name } => {
                let txn = tree.scope.clone().new_txn(false).await?;
                let parent_is_folder = if parent.is_empty() {
                    Ok(())
                } else {
                    rows::by_id(&txn, &tree.collection, &parent)
                        .await
                        .and_then(|entry| match entry {
                            Some(entry) if entry.folder => Ok(()),
                            _ => Err(Error::NoEntry(path.clone())),
                        })
                };
                let (txn, ()) = keep(txn, parent_is_folder).await?;
                let named = rows::named(&txn, &tree.collection, &parent, &name).await;
                let (txn, named) = keep(txn, named).await?;
                match named.into_iter().next() {
                    Some(entry) if entry.folder => refuse(txn, Error::NotAFile(path)).await,
                    Some(entry) => {
                        let input = json!({ "content": content });
                        let updated = rows::update(&txn, &tree.collection, &entry.id, input)
                            .await
                            .and_then(|entry| entry.ok_or_else(|| Error::NoEntry(path.clone())));
                        let (txn, entry) = keep(txn, updated).await?;
                        txn.commit().await?;
                        Ok(entry)
                    }
                    None => {
                        let input = Map::from_iter([
                            ("name".to_string(), json!(name)),
                            ("parent".to_string(), json!(parent)),
                            ("folder".to_string(), json!(false)),
                            ("content".to_string(), content),
                        ]);
                        let added = rows::add(&txn, &tree.collection, input).await;
                        let (txn, entry) = keep(txn, added).await?;
                        txn.commit().await?;
                        Ok(entry)
                    }
                }
            }
        }
    }
}

/// Discards the transaction and answers `error`, which says more than a failed discard.
pub(crate) async fn refuse<T>(txn: TxnNode<'_>, error: Error) -> Result<T> {
    let _ = txn.discard().await;
    Err(error)
}

/// Keeps the transaction of a request if it answered, and discards it if not.
pub(crate) async fn keep<'x, T>(txn: TxnNode<'x>, result: Result<T>) -> Result<(TxnNode<'x>, T)> {
    match result {
        Ok(value) => Ok((txn, value)),
        Err(error) => refuse(txn, error).await,
    }
}
