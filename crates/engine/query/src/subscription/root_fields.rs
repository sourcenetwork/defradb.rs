use graphql_parser::query::{Field, Selection, SelectionSet};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use super::FragmentMap;
use crate::error::{QueryError, Result};
use crate::query_parse::fragment_nesting_error;

/// Borrow one root, expanding each named fragment once at this effective parent.
/// Distinct field AST nodes are not merged by response key.
pub(super) fn single_root_field<'document>(
    selection_set: &'document SelectionSet<'static, String>,
    fragments: &FragmentMap<'document>,
    max_nesting: usize,
) -> Result<&'document Field<'static, String>> {
    let roots = collect_root_fields(&selection_set.items, fragments, max_nesting)?;
    match (roots.count, roots.first) {
        (1, Some(field)) => Ok(field),
        (count, _) => Err(QueryError::parse(format!(
            "subscription must have exactly one root field, found {count}"
        ))),
    }
}

#[derive(Default)]
struct RootFields<'document> {
    first: Option<&'document Field<'static, String>>,
    count: usize,
    #[cfg(test)]
    selections: usize,
}

struct Frame<'document> {
    items: std::slice::Iter<'document, Selection<'static, String>>,
    fragment: Option<&'document str>,
    depth: usize,
    suffix: usize,
}

impl<'document> Frame<'document> {
    fn new(
        items: &'document [Selection<'static, String>],
        fragment: Option<&'document str>,
        depth: usize,
    ) -> Self {
        Self {
            items: items.iter(),
            fragment,
            depth,
            suffix: 0,
        }
    }
}

fn collect_root_fields<'document>(
    items: &'document [Selection<'static, String>],
    fragments: &FragmentMap<'document>,
    max_nesting: usize,
) -> Result<RootFields<'document>> {
    let mut roots = RootFields::default();
    let mut visiting: RapidHashSet<&str> = RapidHashSet::new();
    let mut completed: RapidHashMap<&str, usize> = RapidHashMap::new();
    let mut stack = vec![Frame::new(items, None, 0)];
    while let Some(frame) = stack.last_mut() {
        let Some(item) = frame.items.next() else {
            let finished = stack.pop().expect("the current frame exists");
            let mut suffix = finished.suffix;
            if let Some(name) = finished.fragment {
                visiting.remove(name);
                completed.insert(name, suffix);
                suffix += 1;
            }
            if let Some(parent) = stack.last_mut() {
                parent.suffix = parent.suffix.max(suffix);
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
                roots.count += 1;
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
                if let Some(&suffix) = completed.get(name) {
                    // A shallow first visit cannot validate a deeper shared path.
                    if suffix > max_nesting - depth {
                        return Err(fragment_nesting_error(max_nesting));
                    }
                    frame.suffix = frame.suffix.max(suffix + 1);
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
