use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForeignKeyInfo {
    pub constraint_name: String,
    pub from_table: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
    pub on_delete_cascade: bool,
    /// The collections the two tables were when the reference was registered:
    /// the reference is of those, whatever the names mean later. `None` is a
    /// table no collection had the name of then, which applies to whichever
    /// takes it.
    pub from_collection: Option<String>,
    pub to_collection: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexInfo {
    pub index_name: String,
    pub table_name: String,
    #[allow(dead_code)]
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrimaryKeyInfo {
    pub table_name: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedForeignKey {
    pub constraint_name: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
    pub on_delete_cascade: bool,
}

/// One thing a DDL statement declared. A statement inside a transaction keeps
/// its changes with that transaction until it commits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DdlChange {
    ForeignKey(ForeignKeyInfo),
    Index(IndexInfo),
    PrimaryKey(PrimaryKeyInfo),
}

impl DdlChange {
    pub fn foreign_key(
        from_table: &str,
        from_collection: Option<String>,
        fk: &ParsedForeignKey,
        to_collection: Option<String>,
    ) -> Self {
        Self::ForeignKey(ForeignKeyInfo {
            constraint_name: fk.constraint_name.clone(),
            from_table: from_table.to_string(),
            from_column: fk.from_column.clone(),
            to_table: fk.to_table.clone(),
            to_column: fk.to_column.clone(),
            on_delete_cascade: fk.on_delete_cascade,
            from_collection,
            to_collection,
        })
    }
}

/// What every session reads: the changes of every statement that is
/// autocommitted or whose transaction committed.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct DdlMetadata {
    pub foreign_keys: Vec<ForeignKeyInfo>,
    pub indexes: Vec<IndexInfo>,
    pub primary_keys: Vec<PrimaryKeyInfo>,
}

impl DdlMetadata {
    /// Append `change` to the list of its own kind.
    pub fn apply(&mut self, change: &DdlChange) {
        match change {
            DdlChange::ForeignKey(fk) => self.foreign_keys.push(fk.clone()),
            DdlChange::Index(index) => self.indexes.push(index.clone()),
            DdlChange::PrimaryKey(key) => self.primary_keys.push(key.clone()),
        }
    }

    pub fn primary_key_for(&self, table_name: &str) -> Option<&PrimaryKeyInfo> {
        self.primary_keys
            .iter()
            .find(|pk| pk.table_name == table_name)
    }

    /// Every `ON DELETE CASCADE` reference, when at least one points at
    /// `table`: a delete of `table` follows them, and through its descendants.
    pub fn cascade_references(&self, table: &str) -> Option<Vec<ForeignKeyInfo>> {
        let edges = self.foreign_keys.iter().filter(|fk| fk.on_delete_cascade);
        edges
            .clone()
            .any(|fk| fk.to_table == table)
            .then(|| edges.cloned().collect())
    }
}
