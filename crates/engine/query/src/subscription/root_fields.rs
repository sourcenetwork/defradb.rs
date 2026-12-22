use graphql_parser::query::{Field, Selection, SelectionSet};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use super::FragmentMap;
use crate::error::{QueryError, Result};
use crate::query_parse::fragment_nesting_error;

/// Borrow one root. Each named fragment's AST is walked once and its depth and
/// root count are memoized, so a repeated spread costs one lookup yet counts its
/// roots again, as the query parser's expansion does. Distinct field AST nodes
/// are not merged by response key.
pub(super) fn single_root_field<'document, 'source>(
    selection_set: &'document SelectionSet<'source, String>,
    fragments: &FragmentMap<'document, 'source>,
    max_nesting: usize,
) -> Result<&'document Field<'source, String>> {
    let roots = collect_root_fields(&selection_set.items, fragments, max_nesting)?;
    match (roots.count, roots.first) {
        (1, Some(field)) => Ok(field),
        _ => Err(root_count_error()),
    }
}

/// Refuse a subscription that cannot open: an unsupported root field anywhere
/// among its roots (the first in document order, as Go validates fields before
/// it counts them), else a root count other than one. Walk errors come first.
pub(crate) fn check_subscription_root<'document, 'source>(
    selection_set: &'document SelectionSet<'source, String>,
    fragments: &FragmentMap<'document, 'source>,
    max_nesting: usize,
) -> Result<()> {
    let roots = collect_root_fields(&selection_set.items, fragments, max_nesting)?;
    if let Some(field) = roots.unsupported {
        super::root_shape(field)?;
    }
    if roots.count != 1 {
        return Err(root_count_error());
    }
    Ok(())
}

fn root_count_error() -> QueryError {
    QueryError::parse("subscription must have exactly one root field")
}

#[derive(Default)]
struct RootFields<'document, 'source> {
    first: Option<&'document Field<'source, String>>,
    unsupported: Option<&'document Field<'source, String>>,
    count: usize,
    #[cfg(test)]
    selections: usize,
}

/// What one finished fragment contributes wherever it is spread again.
#[derive(Clone, Copy)]
struct Completed {
    suffix: usize,
    roots: usize,
}

struct Frame<'document, 'source> {
    items: std::slice::Iter<'document, Selection<'source, String>>,
    fragment: Option<&'document str>,
    depth: usize,
    suffix: usize,
    roots: usize,
}

impl<'document, 'source> Frame<'document, 'source> {
    fn new(
        items: &'document [Selection<'source, String>],
        fragment: Option<&'document str>,
        depth: usize,
    ) -> Self {
        Self {
            items: items.iter(),
            fragment,
            depth,
            suffix: 0,
            roots: 0,
        }
    }
}

fn collect_root_fields<'document, 'source>(
    items: &'document [Selection<'source, String>],
    fragments: &FragmentMap<'document, 'source>,
    max_nesting: usize,
) -> Result<RootFields<'document, 'source>> {
    let mut roots = RootFields::default();
    let mut visiting: RapidHashSet<&str> = RapidHashSet::new();
    let mut completed: RapidHashMap<&str, Completed> = RapidHashMap::new();
    let mut stack = vec![Frame::new(items, None, 0)];
    while let Some(frame) = stack.last_mut() {
        let Some(item) = frame.items.next() else {
            let finished = stack.pop().expect("the current frame exists");
            let mut suffix = finished.suffix;
            if let Some(name) = finished.fragment {
                visiting.remove(name);
                completed.insert(
                    name,
                    Completed {
                        suffix,
                        roots: finished.roots,
                    },
                );
                suffix += 1;
            }
            if let Some(parent) = stack.last_mut() {
                parent.suffix = parent.suffix.max(suffix);
                parent.roots = parent.roots.saturating_add(finished.roots);
            } else {
                roots.count = finished.roots;
            }
            continue;
        };
        #[cfg(test)]
        {
            roots.selections += 1;
        }
        match item {
            Selection::Field(field) => {
                roots.first.get_or_insert(field);
                if roots.unsupported.is_none() && super::root_shape(field).is_err() {
                    roots.unsupported = Some(field);
                }
                frame.roots = frame.roots.saturating_add(1);
            }
            Selection::InlineFragment(inline) => {
                let depth = frame.depth;
                stack.push(Frame::new(&inline.selection_set.items, None, depth));
            }
            Selection::FragmentSpread(spread) => {
                let name = spread.fragment_name.as_str();
                if visiting.contains(name) {
                    return Err(QueryError::parse(format!(
                        "circular fragment reference detected: '{name}'"
                    )));
                }
                let fragment = fragments
                    .get(name)
                    .ok_or_else(|| QueryError::parse(format!("Unknown fragment \"{name}\".")))?;
                if frame.depth >= max_nesting {
                    return Err(fragment_nesting_error(max_nesting));
                }
                let depth = frame.depth + 1;
                if let Some(&Completed { suffix, roots }) = completed.get(name) {
                    // A shallow first visit cannot validate a deeper shared path.
                    if suffix > max_nesting - depth {
                        return Err(fragment_nesting_error(max_nesting));
                    }
                    frame.suffix = frame.suffix.max(suffix + 1);
                    frame.roots = frame.roots.saturating_add(roots);
                } else {
                    visiting.insert(name);
                    stack.push(Frame::new(&fragment.selection_set.items, Some(name), depth));
                }
            }
        }
    }
    Ok(roots)
}

#[cfg(test)]
#[path = "root_fields_tests.rs"]
mod tests;
