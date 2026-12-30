//! Nested fields an ORDER BY reads but the selection does not render.

use crate::mapper::{Requestable, Select};

/// Strip helper keys at the first unselected level. The root mapping already
/// hides an unselected first relation; below it joins store rendered objects.
pub(super) fn ordering_only_fields(select: &Select) -> Vec<(String, String)> {
    let mut hidden = Vec::new();
    collect_orders(select, &mut Vec::new(), &mut hidden);
    hidden
}

fn collect_orders<'a>(
    select: &'a Select,
    parent: &mut Vec<&'a str>,
    hidden: &mut Vec<(String, String)>,
) {
    if let Some(order) = &select.order_by {
        for condition in &order.conditions {
            let path = &condition.fields;
            if path.len() > 1 || (!path.is_empty() && !parent.is_empty()) {
                collect_hidden(select, path, parent, hidden);
            }
        }
    }

    // Each relation can order its own rows even when the root has no order.
    for field in &select.fields {
        if let Requestable::Select(child) = field {
            parent.push(child.field.output_name());
            collect_orders(child, parent, hidden);
            parent.pop();
        }
    }
}

fn collect_hidden<'a>(
    select: &'a Select,
    path: &[String],
    parent: &mut Vec<&'a str>,
    hidden: &mut Vec<(String, String)>,
) {
    let key = &path[0];
    let mut rendered = false;
    for field in &select.fields {
        let output = match field {
            Requestable::Field(f) => f.output_name(),
            Requestable::Aggregate(a) => a.output_name(),
            Requestable::Similarity(s) => s.output_name(),
            Requestable::FullTextSearch(fts) => fts.output_name(),
            Requestable::Select(child) => {
                let output = child.field.output_name();
                if path.len() > 1 && (child.field.name == *key || output == key) {
                    parent.push(output);
                    collect_hidden(child, &path[1..], parent, hidden);
                    parent.pop();
                }
                output
            }
        };
        rendered |= output == key;
    }
    if !parent.is_empty() && !rendered {
        // GraphQL output names cannot contain dots.
        hidden.push((parent.join("."), key.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::ordering_only_fields;

    fn strip_list(query: &str) -> Vec<(String, String)> {
        ordering_only_fields(&crate::parse_query(query).unwrap()[0])
    }

    #[test]
    fn selected_nested_relation_is_kept() {
        let query = "query { Publisher(order: {printed: {author: {name: ASC}}}) { name printed { name author { name } } } }";
        assert!(strip_list(query).is_empty());
    }

    #[test]
    fn aliased_relation_and_field_are_kept() {
        for query in [
            "query { Book(order: {_alias: {writer: {age: ASC}}}) { name writer: author { age } } }",
            "query { Book(order: {author: {_alias: {authorAge: ASC}}}) { name author { authorAge: age } } }",
        ] {
            assert!(strip_list(query).is_empty(), "{query}");
        }
    }

    #[test]
    fn nested_orders_start_at_their_own_output_path() {
        let query = "{ Library { shelf: publishers(order: {printed: {author: {name: ASC}}}) { printed { author { _docID } } } } }";
        assert_eq!(
            strip_list(query),
            vec![("shelf.printed.author".into(), "name".into())]
        );
    }

    #[test]
    fn a_selected_similarity_alias_is_not_a_sort_helper() {
        let query = "{ Publisher(order: {printed: {author: {_alias: {score: DESC}}}}) { printed { author { score: SIMILARITY(embedding: {vector: [1, 0]}) } } } }";
        assert!(strip_list(query).is_empty());
    }

    #[test]
    fn unselected_order_field_is_stripped_under_the_output_key() {
        let query = "query { Book(order: {author: {age: ASC}}) { name writer: author { name } } }";
        assert_eq!(strip_list(query), vec![("writer".into(), "age".into())]);
    }
}
