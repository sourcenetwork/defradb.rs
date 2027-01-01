//! A tree over one collection, acting as one caller.

use defra_node::ScopedNode;
use schema::{CollectionSelector, FieldKind, ScalarKind};

use crate::error::{Error, Result};
use crate::name;
use crate::rows;

/// A file or a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// The name it is stored under.
    pub name: String,
    /// The name it is found by, another one when an entry beside it has its name.
    pub shown: String,
    /// The folder it is in, empty at the top.
    pub parent: String,
    pub folder: bool,
    /// `None` for a folder and for a file without content.
    pub content: Option<Content>,
}

/// What a file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    pub hash: String,
    pub size: u64,
}

/// A file tree that one collection holds, seen by one caller.
#[derive(Clone)]
pub struct FileTree<'n> {
    pub(crate) scope: ScopedNode<'n>,
    pub(crate) collection: String,
}

const FIELDS: [(&str, ScalarKind); 5] = [
    ("name", ScalarKind::NillableString),
    ("parent", ScalarKind::NillableString),
    ("folder", ScalarKind::NillableBool),
    ("content", ScalarKind::NillableBlob),
    ("nonce", ScalarKind::NillableString),
];

impl<'n> FileTree<'n> {
    /// The SDL of a collection that can hold a tree.
    pub fn sdl(collection: &str) -> String {
        format!(
            "type {collection} @index(fields: [\"parent\", \"name\"]) {{ name: String parent: String folder: Boolean content: Blob nonce: String }}"
        )
    }

    /// Opens the tree `collection` holds, acting as `scope`.
    pub async fn open(scope: ScopedNode<'n>, collection: &str) -> Result<Self> {
        let selector = CollectionSelector::with_names(vec![collection.to_string()]);
        let version = scope.get_collections(&selector).await?.into_iter().next();
        let Some(version) = version else {
            return Err(Error::NotATree {
                collection: collection.to_string(),
                field: "name".to_string(),
            });
        };
        for (field, wanted) in FIELDS {
            let kind = version
                .fields
                .iter()
                .find(|described| described.name == field)
                .map(|described| &described.kind);
            if !matches!(kind, Some(FieldKind::Scalar(actual)) if actual.base_kind() == wanted) {
                return Err(Error::NotATree {
                    collection: collection.to_string(),
                    field: field.to_string(),
                });
            }
        }
        Ok(Self {
            scope,
            collection: collection.to_string(),
        })
    }

    /// The entry at `path`; `None` for the top, which is no document.
    pub async fn find(&self, path: &str) -> Result<Option<Entry>> {
        self.find_in(&self.scope, path).await
    }

    pub(crate) async fn find_in<N>(&self, node: &N, path: &str) -> Result<Option<Entry>>
    where
        N: rows::Runs,
    {
        let (start, steps) = name::start(path)?;
        let mut parent = match start {
            None => String::new(),
            Some(id) => {
                let Some(entry) = rows::by_id(node, &self.collection, id).await? else {
                    return Err(Error::NoEntry(path.to_string()));
                };
                if steps.is_empty() {
                    return Ok(Some(entry));
                }
                if !entry.folder {
                    return Err(Error::NotAFolder(id.to_string()));
                }
                entry.id
            }
        };
        let mut found = None;
        for (index, step) in steps.iter().enumerate() {
            let Some(entry) = self.child(node, &parent, step).await? else {
                return Err(Error::NoEntry(path.to_string()));
            };
            if index + 1 < steps.len() && !entry.folder {
                let beginning = start.unwrap_or_default();
                let upto = steps[..=index].join("/");
                return Err(Error::NotAFolder(format!("{beginning}/{upto}")));
            }
            parent = entry.id.clone();
            found = Some(entry);
        }
        Ok(found)
    }

    /// The entry called `step` in the folder `parent`, shown by another name when
    /// it is apart from another of its folder.
    pub(crate) async fn child<N>(&self, node: &N, parent: &str, step: &str) -> Result<Option<Entry>>
    where
        N: rows::Runs,
    {
        if let Some(entry) = rows::named(node, &self.collection, parent, step)
            .await?
            .into_iter()
            .next()
        {
            return Ok(Some(entry));
        }
        let Some(base) = name::stored(step) else {
            return Ok(None);
        };
        let mut found = rows::named(node, &self.collection, parent, &base)
            .await?
            .into_iter()
            .skip(1)
            .find(|entry| name::apart(&base, &entry.id) == step);
        if let Some(entry) = &mut found {
            entry.shown = step.to_string();
        }
        Ok(found)
    }

    /// The ID of the folder at `path`, empty at the top.
    pub(crate) async fn folder<N>(&self, node: &N, path: &str) -> Result<String>
    where
        N: rows::Runs,
    {
        match self.find_in(node, path).await? {
            None => Ok(String::new()),
            Some(entry) if entry.folder => Ok(entry.id),
            Some(_) => Err(Error::NotAFolder(path.to_string())),
        }
    }

    /// A page of the folder at `path`, by name: about `limit` entries, and never a
    /// part of the entries of one name. The next page is the one `after` the last
    /// entry's `name`.
    pub async fn list(&self, path: &str, after: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let parent = self.folder(&self.scope, path).await?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut entries = rows::page(
            &self.scope,
            &self.collection,
            &parent,
            after,
            limit.saturating_add(1),
        )
        .await?;
        if entries.len() > limit {
            let cut = entries[limit].name == entries[limit - 1].name;
            entries.truncate(limit);
            if cut {
                let last = entries[limit - 1].name.clone();
                while entries
                    .last()
                    .is_some_and(|entry| entry.name == last.as_str())
                {
                    entries.pop();
                }
                entries.extend(rows::named(&self.scope, &self.collection, &parent, &last).await?);
            }
        }
        show_apart(&mut entries);
        Ok(entries)
    }
}

/// Marks every entry of a run of one name with the name it is found by.
fn show_apart(entries: &mut [Entry]) {
    for index in 1..entries.len() {
        if entries[index].name == entries[index - 1].name {
            let shown = name::apart(&entries[index].name, &entries[index].id);
            entries[index].shown = shown;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, id: &str) -> Entry {
        Entry {
            id: id.to_string(),
            name: name.to_string(),
            shown: name.to_string(),
            parent: String::new(),
            folder: false,
            content: None,
        }
    }

    #[test]
    fn show_apart_leaves_no_entries() {
        let mut entries: Vec<Entry> = Vec::new();
        show_apart(&mut entries);
        assert!(entries.is_empty());
    }

    #[test]
    fn show_apart_leaves_names_of_their_own() {
        let mut entries = vec![entry("a.wav", "bae-1"), entry("b.wav", "bae-2")];
        show_apart(&mut entries);
        assert_eq!(entries[0].shown, "a.wav");
        assert_eq!(entries[1].shown, "b.wav");
    }

    #[test]
    fn show_apart_marks_all_after_the_first_of_one_name() {
        let mut entries = vec![
            entry("talk.wav", "bae-1a2b3c4d"),
            entry("talk.wav", "bae-2a2b3c4d"),
            entry("talk.wav", "bae-3a2b3c4d"),
        ];
        show_apart(&mut entries);
        assert_eq!(entries[0].shown, "talk.wav");
        assert_eq!(entries[1].shown, "talk (2a2b3c4d).wav");
        assert_eq!(entries[2].shown, "talk (3a2b3c4d).wav");
    }
}
