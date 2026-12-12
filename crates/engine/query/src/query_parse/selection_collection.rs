use graphql_parser::query::{Selection, SelectionSet};
use rapidhash::{RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{AggregateType, Field as SelectField, Requestable};

use super::super::aggregates::parse_aggregate_field;
use super::super::limits::FragmentPath;
use super::super::mutations::{parse_bm25_field, parse_similarity_field};
use super::{parse_field_to_select, push_unique, FragmentMap};

/// Parse a selection set into fields and document mapping.
pub(in crate::query_parse) fn parse_selection_set<'source>(
    selection_set: &SelectionSet<'source, String>,
    _collection_name: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    fragments: &FragmentMap<'_, 'source>,
    visiting: &mut FragmentPath,
) -> Result<(Vec<Requestable>, DocumentMapping)> {
    let mut collector = SelectionCollector::default();
    collector.collect(selection_set, variables, fragments, visiting)?;
    Ok((collector.fields, collector.mapping))
}

#[derive(Default)]
pub(super) struct SelectionCollector {
    pub(super) fields: Vec<Requestable>,
    pub(super) mapping: DocumentMapping,
    pub(super) expanded: RapidHashSet<String>,
    #[cfg(test)]
    pub(super) selections_visited: usize,
}

impl SelectionCollector {
    pub(super) fn collect<'source>(
        &mut self,
        selection_set: &SelectionSet<'source, String>,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        fragments: &FragmentMap<'_, 'source>,
        visiting: &mut FragmentPath,
    ) -> Result<()> {
        for selection in &selection_set.items {
            #[cfg(test)]
            {
                self.selections_visited += 1;
            }
            match selection {
                Selection::Field(field) => {
                    let field_name = field.name.clone();
                    let alias = field.alias.clone();

                    // Check if this is a BM25 full-text score field
                    if field_name == "BM25" {
                        let fts = parse_bm25_field(field, variables)?;
                        let fts = if let Some(ref a) = alias {
                            fts.with_alias(a.clone())
                        } else {
                            fts
                        };

                        push_unique(
                            &mut self.fields,
                            &mut self.mapping,
                            Requestable::FullTextSearch(fts),
                        );
                        continue;
                    }

                    // Check if this is a _similarity field
                    if field_name == "SIMILARITY" {
                        let similarity = parse_similarity_field(field, variables)?;
                        let sim = if let Some(ref a) = alias {
                            similarity.with_alias(a.clone())
                        } else {
                            similarity
                        };

                        push_unique(
                            &mut self.fields,
                            &mut self.mapping,
                            Requestable::Similarity(sim),
                        );
                        continue;
                    }

                    // Check if this is an aggregate field (_count, _sum, _avg, _min, _max)
                    if let Some(agg_type) = AggregateType::parse(&field_name) {
                        let mut aggregate = parse_aggregate_field(field, agg_type, variables)?;

                        // Set alias if provided
                        if let Some(ref a) = alias {
                            aggregate = aggregate.with_alias(a.clone());
                        }

                        push_unique(
                            &mut self.fields,
                            &mut self.mapping,
                            Requestable::Aggregate(aggregate),
                        );
                    } else if !field.selection_set.items.is_empty() {
                        // This is a nested select (relation)
                        let nested = parse_field_to_select(field, variables, fragments, visiting)?;

                        push_unique(
                            &mut self.fields,
                            &mut self.mapping,
                            Requestable::Select(Box::new(nested)),
                        );
                    } else {
                        // Simple field
                        let select_field = if let Some(a) = alias {
                            SelectField::with_alias(&field_name, a)
                        } else {
                            SelectField::new(&field_name)
                        };

                        push_unique(
                            &mut self.fields,
                            &mut self.mapping,
                            Requestable::Field(select_field),
                        );
                    }
                }
                Selection::FragmentSpread(spread) => {
                    // Check for circular fragment reference
                    if visiting.contains(&spread.fragment_name) {
                        return Err(QueryError::parse(format!(
                            "circular fragment reference detected: '{}'",
                            spread.fragment_name
                        )));
                    }

                    if !self.expanded.insert(spread.fragment_name.clone()) {
                        continue;
                    }

                    // Look up the fragment by name
                    let frag = fragments.get(&spread.fragment_name).ok_or_else(|| {
                        QueryError::parse(format!("Unknown fragment \"{}\".", spread.fragment_name))
                    })?;

                    visiting.check_nesting()?;
                    // Mark this fragment as being visited
                    visiting.insert(spread.fragment_name.clone());

                    self.collect(&frag.selection_set, variables, fragments, visiting)?;
                    visiting.remove(&spread.fragment_name);
                }
                Selection::InlineFragment(inline) => {
                    self.collect(&inline.selection_set, variables, fragments, visiting)?;
                }
            }
        }

        Ok(())
    }
}
