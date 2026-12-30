//! What an import tells its caller once it is recorded
//! (`defra.backup.car.import.access_control`).

use car::record::RelationshipState;
use serde::{Deserialize, Serialize};

/// A recorded import's result: the backup's relationships it skipped, each on
/// a document or collection that no import of this file or its chain
/// created (one the node held before, or one it does not hold at all), and
/// which the node does not hold as it stands. A relationship the import
/// stored or accepted is not in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    /// How many relationships the import skipped.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: usize,
    /// Each relationship the import skipped, in the file's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_relationships: Vec<SkippedRelationship>,
}

/// One relationship an import skipped, by its five fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedRelationship {
    /// The policy's ID.
    pub policy: String,
    /// The resource the relationship is on.
    pub resource: String,
    /// The DocID, or the collection ID of a `@branchable` collection.
    pub object: String,
    /// The relation it grants.
    pub relation: String,
    /// The identity's DID it grants the relation to, or `*`.
    pub subject: String,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl ImportReport {
    /// Adds `relationship` to what the import skipped, and logs it.
    pub(super) fn skip(&mut self, relationship: &RelationshipState) {
        tracing::info!(
            policy = %relationship.policy,
            resource = %relationship.resource,
            object = %relationship.object,
            relation = %relationship.relation,
            subject = %relationship.subject,
            "backup import skipped a relationship on a document or collection that no import of this file or its chain created"
        );
        self.skipped += 1;
        self.skipped_relationships.push(SkippedRelationship {
            policy: relationship.policy.clone(),
            resource: relationship.resource.clone(),
            object: relationship.object.clone(),
            relation: relationship.relation.clone(),
            subject: relationship.subject.clone(),
        });
    }

    /// Adds what `other`, a later file of the same chain, skipped.
    pub fn extend(&mut self, other: ImportReport) {
        self.skipped += other.skipped;
        self.skipped_relationships
            .extend(other.skipped_relationships);
    }
}

/// The lines the CLI prints after a file's import: nothing when the import
/// skipped nothing, else a count and one line for each skipped relationship.
impl std::fmt::Display for ImportReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.skipped == 0 {
            return Ok(());
        }
        writeln!(
            f,
            "Skipped {} relationship(s) on documents and collections no import of this file or its chain created:",
            self.skipped
        )?;
        for relationship in &self.skipped_relationships {
            writeln!(
                f,
                "  policy={} resource={} object={} relation={} subject={}",
                relationship.policy,
                relationship.resource,
                relationship.object,
                relationship.relation,
                relationship.subject
            )?;
        }
        Ok(())
    }
}
