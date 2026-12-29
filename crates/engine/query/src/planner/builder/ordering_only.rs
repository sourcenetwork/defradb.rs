//! Nested fields an ORDER BY reads but the selection does not render.

use crate::mapper::{Requestable, Select};

/// Strip helper keys at the first unselected level. The root mapping already
/// hides an unselected first relation; below it joins store rendered objects.
pub(super) fn ordering_only_fields(select: &Select) -> Vec<(String, String)> {
    let mut hidden = Vec::new();
    if let Some(order) = &select.order_by {
        for condition in &order.conditions {
            if condition.fields.len() > 1 {
                collect_hidden(select, &condition.fields, "", &mut hidden);
            }
        }
    }
    hidden
}

fn collect_hidden(
    select: &Select,
    path: &[String],
    parent: &str,
    hidden: &mut Vec<(String, String)>,
) {
    let key = &path[0];
    let mut rendered = false;
    for field in &select.fields {
        match field {
            Requestable::Field(f) => rendered |= f.output_name() == key,
            Requestable::Select(child) => {
                let output = child.field.output_name();
                rendered |= output == key;
                if path.len() > 1 && (child.field.name == *key || output == key) {
                    // GraphQL output names cannot contain dots.
                    if parent.is_empty() {
                        collect_hidden(child, &path[1..], output, hidden);
                    } else {
                        collect_hidden(child, &path[1..], &format!("{parent}.{output}"), hidden);
                    }
                }
            }
            _ => {}
        }
    }
    if !parent.is_empty() && !rendered {
        hidden.push((parent.to_owned(), key.clone()));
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
    fn unselected_order_field_is_stripped_under_the_output_key() {
        let query = "query { Book(order: {author: {age: ASC}}) { name writer: author { name } } }";
        assert_eq!(strip_list(query), vec![("writer".into(), "age".into())]);
    }
}
