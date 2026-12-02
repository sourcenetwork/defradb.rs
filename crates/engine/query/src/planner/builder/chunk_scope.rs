use schema::{CollectionVersion, FieldKind, ScalarKind, CHUNK_SOURCE_FIELD};

use crate::mapper::{Requestable, Select};
use crate::plan::chunk_source_index;

use super::Planner;

impl Planner {
    pub(super) fn chunk_source_index(
        &self,
        select: &Select,
        chunks: &CollectionVersion,
    ) -> Option<String> {
        let source = chunks.chunk_of.as_ref()?;
        self.fetcher
            .as_ref()
            .filter(|f| f.supports_index_queries())?;
        if select.show_deleted
            || select.exhaustive
            || !select
                .fields
                .iter()
                .any(|f| matches!(f, Requestable::Similarity(_)))
        {
            return None;
        }

        let filter = select.filter.as_ref()?;
        if filter.conditions().len() != 1 || !filter.conditions().contains_key(CHUNK_SOURCE_FIELD) {
            return None;
        }
        let filter = filter.extract_relation_filter(CHUNK_SOURCE_FIELD)?;
        let (field, condition) = filter.conditions().iter().next()?;
        let condition = condition.as_object()?;
        if filter.conditions().len() != 1
            || condition.len() != 1
            || !condition
                .get("_eq")
                .is_some_and(serde_json::Value::is_string)
        {
            return None;
        }

        let parent = self.get_collection(&source.collection)?;
        let description = parent.field_by_name(field)?;
        if !matches!(
            description.kind,
            FieldKind::Scalar(ScalarKind::String | ScalarKind::NillableString)
        ) {
            return None;
        }

        chunk_source_index(chunks)
    }
}
