use graphql_parser::query::{Definition, OperationDefinition, Selection, SelectionSet};
use rapidhash::{HashMapExt, RapidHashMap};

use crate::error::{QueryError, Result};

#[derive(Default)]
struct Summary<'document> {
    local_depth: usize,
    spreads: Vec<(&'document str, usize)>,
}

impl Summary<'_> {
    fn depth(&self, heights: &RapidHashMap<&str, usize>) -> usize {
        self.spreads
            .iter()
            .filter_map(|(name, depth)| {
                heights
                    .get(name)
                    .map(|height| depth.saturating_add(*height))
            })
            .fold(self.local_depth, usize::max)
    }
}

struct Depths<'document> {
    heights: RapidHashMap<&'document str, usize>,
    roots: Vec<Summary<'document>>,
    #[cfg(test)]
    completed: Vec<&'document str>,
}

/// Validates the longest fragment chain independently of field depth or execution skips.
pub(crate) fn check(definitions: &[Definition<'_, String>], max_nesting: usize) -> Result<()> {
    super::check_fragment_cycles(definitions)?;
    let depths = analyze(definitions);
    if depths
        .roots
        .iter()
        .any(|root| root.depth(&depths.heights) > max_nesting)
    {
        return Err(QueryError::introspection(format!(
            "The recursion depth of the query cannot be greater than `{max_nesting}`"
        )));
    }
    Ok(())
}

fn summarize<'document>(selections: &'document SelectionSet<'_, String>) -> Summary<'document> {
    let mut summary = Summary::default();
    let mut pending = vec![(selections, 0usize)];
    while let Some((selections, depth)) = pending.pop() {
        summary.local_depth = summary.local_depth.max(depth);
        for selection in &selections.items {
            match selection {
                Selection::Field(field) => pending.push((&field.selection_set, depth)),
                Selection::InlineFragment(fragment) => {
                    pending.push((&fragment.selection_set, depth.saturating_add(1)));
                }
                Selection::FragmentSpread(spread) => {
                    let next = depth.saturating_add(1);
                    summary.local_depth = summary.local_depth.max(next);
                    summary.spreads.push((&spread.fragment_name, next));
                }
            }
        }
    }
    summary
}

fn analyze<'document>(definitions: &'document [Definition<'_, String>]) -> Depths<'document> {
    let mut summaries = RapidHashMap::new();
    let mut depths = Depths {
        heights: RapidHashMap::new(),
        roots: Vec::new(),
        #[cfg(test)]
        completed: Vec::new(),
    };
    for definition in definitions {
        let root = match definition {
            Definition::Fragment(fragment) => {
                summaries.insert(fragment.name.as_str(), summarize(&fragment.selection_set));
                continue;
            }
            Definition::Operation(OperationDefinition::Query(operation)) => {
                &operation.selection_set
            }
            Definition::Operation(OperationDefinition::Mutation(operation)) => {
                &operation.selection_set
            }
            Definition::Operation(OperationDefinition::Subscription(operation)) => {
                &operation.selection_set
            }
            Definition::Operation(OperationDefinition::SelectionSet(selections)) => selections,
        };
        depths.roots.push(summarize(root));
    }
    for &name in summaries.keys() {
        let mut pending = vec![(name, false)];
        while let Some((name, ready)) = pending.pop() {
            if depths.heights.contains_key(name) {
                continue;
            }
            let summary = &summaries[name];
            if ready {
                depths.heights.insert(name, summary.depth(&depths.heights));
                #[cfg(test)]
                depths.completed.push(name);
            } else {
                // Cycles were checked above, so every child completes before its parent.
                pending.push((name, true));
                pending.extend(
                    summary
                        .spreads
                        .iter()
                        .filter(|(child, _)| summaries.contains_key(child))
                        .map(|(child, _)| (*child, false)),
                );
            }
        }
    }
    depths
}

#[cfg(test)]
#[path = "fragment_depth_tests.rs"]
mod tests;
