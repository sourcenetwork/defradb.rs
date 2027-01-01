use graphql_parser::query::{Definition, OperationDefinition, Selection, SelectionSet};
use rapidhash::{HashMapExt, RapidHashMap};
use rapidhash::{HashSetExt, RapidHashSet};

use crate::error::QueryError;
use crate::error::Result;

#[derive(Default)]
struct Summary<'document> {
    local_depth: usize,
    spreads: Vec<(&'document str, usize, bool)>,
}

#[derive(Default)]
struct Height {
    ordinary: usize,
    wrapper: usize,
    inner: usize,
}

impl Summary<'_> {
    fn depth(&self, heights: &RapidHashMap<&str, Height>) -> usize {
        self.spreads
            .iter()
            .filter_map(|(name, depth, cursor)| {
                heights.get(name).map(|height| {
                    if *cursor {
                        depth
                            .saturating_add(height.wrapper)
                            .max(depth.saturating_sub(1).saturating_add(height.inner))
                    } else {
                        depth.saturating_add(height.ordinary)
                    }
                })
            })
            .fold(self.local_depth, usize::max)
    }
}

struct Depths<'document> {
    heights: RapidHashMap<&'document str, Height>,
    maximum: usize,
    #[cfg(test)]
    completed: Vec<&'document str>,
}

/// Validates the longest fragment chain independently of field depth or execution skips.
#[cfg(any(test, not(feature = "introspection")))]
pub(crate) fn check(definitions: &[Definition<'_, String>], max_nesting: usize) -> Result<()> {
    check_graph(definitions)?;
    let depths = analyze(definitions);
    if depths.maximum > max_nesting {
        return Err(QueryError::introspection(format!(
            "The recursion depth of the query cannot be greater than `{max_nesting}`"
        )));
    }
    Ok(())
}

pub(super) fn check_graph(definitions: &[Definition<'_, String>]) -> Result<()> {
    let mut seen = RapidHashSet::new();
    for definition in definitions {
        if let Definition::Fragment(fragment) = definition {
            if !seen.insert(fragment.name.as_str()) {
                return Err(QueryError::introspection(format!(
                    "fragment {} is defined twice",
                    fragment.name
                )));
            }
        }
    }
    super::check_fragment_cycles(definitions)
}

fn summarize<'document>(
    selections: &'document SelectionSet<'_, String>,
    count_inline: bool,
) -> Summary<'document> {
    let mut summary = Summary::default();
    let mut pending = vec![(selections, 0usize, false)];
    while let Some((selections, depth, cursor)) = pending.pop() {
        summary.local_depth = summary.local_depth.max(depth);
        for selection in &selections.items {
            match selection {
                Selection::Field(field) => {
                    let wrapper = !count_inline && field.name == "_cursor";
                    pending.push((&field.selection_set, depth, wrapper));
                }
                Selection::InlineFragment(fragment) => {
                    pending.push((
                        &fragment.selection_set,
                        depth.saturating_add(usize::from(count_inline)),
                        cursor,
                    ));
                }
                Selection::FragmentSpread(spread) => {
                    let next = depth.saturating_add(1);
                    summary.local_depth = summary.local_depth.max(next);
                    summary.spreads.push((&spread.fragment_name, next, cursor));
                }
            }
        }
    }
    summary
}

/// A cursor wrapper is flattened before the inner collection and page-info
/// walks begin. Both walks start at the depth enclosing the wrapper.
fn cursor_height(
    selections: &SelectionSet<'_, String>,
    heights: &RapidHashMap<&str, Height>,
) -> (usize, usize) {
    let mut wrapper = 0;
    let mut inner = 0;
    let mut pending = vec![selections];
    while let Some(selections) = pending.pop() {
        for selection in &selections.items {
            match selection {
                Selection::Field(field) => {
                    inner = inner.max(summarize(&field.selection_set, false).depth(heights));
                }
                Selection::InlineFragment(fragment) => pending.push(&fragment.selection_set),
                Selection::FragmentSpread(spread) => {
                    if let Some(height) = heights.get(spread.fragment_name.as_str()) {
                        wrapper = wrapper.max(1 + height.wrapper);
                        inner = inner.max(height.inner);
                    }
                }
            }
        }
    }
    (wrapper, inner)
}

#[cfg(any(test, not(feature = "introspection")))]
fn analyze<'document>(definitions: &'document [Definition<'_, String>]) -> Depths<'document> {
    analyze_selected(definitions, None, true)
}

pub(super) fn check_selected(
    definitions: &[Definition<'_, String>],
    operation_name: Option<&str>,
    max_nesting: usize,
) -> Result<()> {
    check_graph(definitions)?;
    let depths = analyze_selected(definitions, operation_name, false);
    if depths.maximum > max_nesting {
        return Err(super::limits::fragment_nesting_error(max_nesting));
    }
    Ok(())
}

fn analyze_selected<'document>(
    definitions: &'document [Definition<'_, String>],
    operation_name: Option<&str>,
    count_inline: bool,
) -> Depths<'document> {
    let mut summaries = RapidHashMap::new();
    let mut depths = Depths {
        heights: RapidHashMap::new(),
        maximum: 0,
        #[cfg(test)]
        completed: Vec::new(),
    };
    for definition in definitions {
        if let Definition::Fragment(fragment) = definition {
            summaries.insert(
                fragment.name.as_str(),
                (
                    summarize(&fragment.selection_set, count_inline),
                    &fragment.selection_set,
                ),
            );
        }
    }
    let mut roots = Vec::new();
    for definition in definitions {
        if let Definition::Operation(operation) = definition {
            if operation_name.is_some()
                && super::parser::operation_name_of(operation) != operation_name
            {
                continue;
            }
        }
        let root = match definition {
            Definition::Fragment(_) => continue,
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
        roots.push(summarize(root, count_inline));
    }
    let needs_cursor = roots
        .iter()
        .chain(summaries.values().map(|(summary, _)| summary))
        .any(|summary| summary.spreads.iter().any(|(_, _, cursor)| *cursor));
    for &name in summaries.keys() {
        let mut pending = vec![(name, false)];
        while let Some((name, ready)) = pending.pop() {
            if depths.heights.contains_key(name) {
                continue;
            }
            let (summary, selections) = &summaries[name];
            if ready {
                let ordinary = summary.depth(&depths.heights);
                let (wrapper, inner) = if needs_cursor {
                    cursor_height(selections, &depths.heights)
                } else {
                    (0, 0)
                };
                depths.heights.insert(
                    name,
                    Height {
                        ordinary,
                        wrapper,
                        inner,
                    },
                );
                #[cfg(test)]
                depths.completed.push(name);
            } else {
                // Cycles were checked above, so every child completes before its parent.
                pending.push((name, true));
                pending.extend(
                    summary
                        .spreads
                        .iter()
                        .filter(|(child, _, _)| summaries.contains_key(child))
                        .map(|(child, _, _)| (*child, false)),
                );
            }
        }
    }
    for root in roots {
        depths.maximum = depths.maximum.max(root.depth(&depths.heights));
    }
    depths
}

#[cfg(test)]
#[path = "fragment_depth_tests.rs"]
mod tests;
