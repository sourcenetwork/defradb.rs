use graphql_parser::query::{Selection, SelectionSet};
use rapidhash::{RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::Requestable;

use super::super::limits::FragmentPath;
use super::{parse_field_into, FragmentMap};

/// Parse a selection set into fields and document mapping.
pub(in crate::query_parse) fn parse_selection_set<'source>(
    selection_set: &SelectionSet<'source, String>,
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
                Selection::Field(field) => parse_field_into(
                    &mut self.fields,
                    &mut self.mapping,
                    field,
                    variables,
                    fragments,
                    visiting,
                )?,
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
