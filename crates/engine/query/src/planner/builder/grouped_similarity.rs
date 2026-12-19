use schema::{CollectionVersion, CHUNK_SOURCE_ID_FIELD};

use super::{PlanResult, Planner};
use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{OrderDirection, Requestable, Select};
use crate::plan::grouped_similarity::{GroupedSimilarityNode, PageLimits, ZeroScore};

impl Planner {
    pub(super) fn plan_grouped_similarity(
        &self,
        select: &Select,
        collection: &CollectionVersion,
    ) -> Result<Option<PlanResult>> {
        if collection.chunk_of.is_none()
            || select.is_cursor
            || select.show_deleted
            || select.order_by.is_some()
            || select
                .filter
                .as_ref()
                .is_some_and(|filter| filter.waits_for_scores())
            || !select
                .group_by
                .as_ref()
                .is_some_and(|group| group.fields.as_slice() == [CHUNK_SOURCE_ID_FIELD])
        {
            return Ok(None);
        }
        let Some(group_limit) = positive_limit(select) else {
            return Ok(None);
        };
        let mut group = None;
        for field in &select.fields {
            match field {
                Requestable::Field(field) if field.name == CHUNK_SOURCE_ID_FIELD => {}
                Requestable::Select(nested) if nested.field.name == "GROUP" && group.is_none() => {
                    group = Some(nested.as_ref());
                }
                _ => return Ok(None),
            }
        }
        let Some(group) = group else {
            return Ok(None);
        };
        let Some(member_limit) = positive_limit(group) else {
            return Ok(None);
        };
        if group.filter.is_some()
            || group.doc_ids.is_some()
            || group.cid.is_some()
            || group.group_by.is_some()
            || group.show_deleted
        {
            return Ok(None);
        }

        let mut scores = group.fields.iter().filter_map(|field| match field {
            Requestable::Similarity(similarity) => {
                Some((similarity.output_name(), ZeroScore::Ranked))
            }
            Requestable::FullTextSearch(fulltext) => {
                Some((fulltext.output_name(), ZeroScore::NotScored))
            }
            _ => None,
        });
        let Some((score_name, zero_score)) = scores.next() else {
            return Ok(None);
        };
        if scores.next().is_some()
            || group.fields.iter().any(|field| {
                !matches!(
                    field,
                    Requestable::Field(_)
                        | Requestable::Similarity(_)
                        | Requestable::FullTextSearch(_)
                )
            })
            || !group.order_by.as_ref().is_some_and(|order| {
                matches!(order.conditions.as_slice(), [key]
                    if key.fields.as_slice() == [score_name]
                        && key.direction == OrderDirection::Desc)
            })
        {
            return Ok(None);
        }

        for field in &group.fields {
            if let Requestable::Similarity(similarity) = field {
                if collection.field_by_name(&similarity.target_field).is_none() {
                    return Err(QueryError::execution(format!(
                        "Unknown argument \"{}\" on field \"SIMILARITY\" of type \"{}\".",
                        similarity.target_field, collection.name
                    )));
                }
            }
        }

        let mut members = select.clone();
        members.group_by = None;
        members.limit = None;
        members.fields = group.fields.clone();
        let mut plan = self.plan_with_index_info(&members)?;
        let mapping = plan.plan.document_map();
        let parent_index = mapping
            .first_index_of_name(CHUNK_SOURCE_ID_FIELD)
            .ok_or_else(|| QueryError::internal("chunk source ID missing from scan mapping"))?;
        let score_index = mapping
            .try_find_index_from_render_key(score_name)
            .ok_or_else(|| QueryError::internal("chunk score missing from scan mapping"))?;
        let list_index = mapping.next_index();
        let mut output = DocumentMapping::new();
        output.add(parent_index, CHUNK_SOURCE_ID_FIELD);
        for field in &select.fields {
            if let Requestable::Field(field) = field {
                output.add_render_key(parent_index, field.output_name());
            }
        }
        output.add(list_index, "GROUP");
        output.add_render_key(list_index, group.field.output_name());
        plan.plan = Box::new(GroupedSimilarityNode::new(
            plan.plan,
            output,
            parent_index,
            score_index,
            list_index,
            PageLimits {
                groups: group_limit,
                members: member_limit,
            },
            zero_score,
        ));
        Ok(Some(plan))
    }
}

fn positive_limit(select: &Select) -> Option<usize> {
    let limit = select.limit.as_ref().filter(|limit| limit.offset == 0)?;
    let requested = limit.limit.filter(|limit| *limit > 0)?;
    Some(usize::try_from(requested).unwrap_or(usize::MAX))
}
