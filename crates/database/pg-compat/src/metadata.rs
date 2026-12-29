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

impl ForeignKeyInfo {
    pub fn new(
        from_table: &str,
        from_collection: Option<String>,
        fk: &ParsedForeignKey,
        to_collection: Option<String>,
    ) -> Self {
        Self {
            constraint_name: fk.constraint_name.clone(),
            from_table: from_table.to_string(),
            from_column: fk.from_column.clone(),
            to_table: fk.to_table.clone(),
            to_column: fk.to_column.clone(),
            on_delete_cascade: fk.on_delete_cascade,
            from_collection,
            to_collection,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedForeignKey {
    pub constraint_name: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
    pub on_delete_cascade: bool,
}

/// What every session reads: the references of every statement that is
/// autocommitted or whose transaction committed. Keys and indexes are in the
/// collection definitions, so references are all this holds.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct DdlMetadata {
    pub foreign_keys: Vec<ForeignKeyInfo>,
}

impl DdlMetadata {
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
