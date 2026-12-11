use super::RelationExpression;
use crate::error::{Error, Result};

impl RelationExpression {
    /// Parse an expression from string format.
    ///
    /// Grammar:
    /// - `_this` -> This
    /// - `relation_name` -> ComputedUserset
    /// - `relation->computed` -> TupleToUserset
    /// - `expr + expr` -> Union
    /// - `expr & expr` -> Intersection
    /// - `expr - expr` -> Difference (note: "->" is NOT a difference operator)
    ///
    /// All operators have equal precedence and are evaluated left-to-right,
    /// matching Go zanzi behavior. Use parentheses to override.
    pub fn parse(input: &str) -> Result<Self> {
        Self::parse_bounded(input, 128)
    }

    fn parse_bounded(input: &str, remaining: usize) -> Result<Self> {
        if remaining == 0 {
            return Err(Error::InvalidExpression(
                "expression exceeds nesting limit of 128".into(),
            ));
        }
        let input = input.trim();
        if input.is_empty() {
            return Err(Error::InvalidExpression("empty expression".into()));
        }

        if input.starts_with('(') && input.ends_with(')') && is_fully_parenthesized(input) {
            return Self::parse_bounded(&input[1..input.len() - 1], remaining - 1);
        }

        if let Some((pos, op)) = find_rightmost_operator(input) {
            let left = Self::parse_bounded(&input[..pos], remaining - 1)?;
            let right = Self::parse_bounded(&input[pos + 1..], remaining - 1)?;

            return match op {
                '+' => Ok(merge_union(left, right)),
                '&' => Ok(merge_intersection(left, right)),
                '-' => Ok(Self::Difference {
                    base: Box::new(left),
                    subtract: Box::new(right),
                }),
                _ => unreachable!(),
            };
        }

        parse_term(input)
    }
}

fn is_fully_parenthesized(input: &str) -> bool {
    if !input.starts_with('(') || !input.ends_with(')') {
        return false;
    }

    let mut depth = 0;
    let chars: Vec<char> = input.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && i < chars.len() - 1 {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

fn find_rightmost_operator(input: &str) -> Option<(usize, char)> {
    let mut depth = 0;
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut rightmost: Option<(usize, char)> = None;

    for i in 0..chars.len() {
        match chars[i].1 {
            '(' => depth += 1,
            ')' => depth -= 1,
            '+' | '&' if depth == 0 => {
                rightmost = Some((chars[i].0, chars[i].1));
            }
            '-' if depth == 0 => {
                if i + 1 < chars.len() && chars[i + 1].1 == '>' {
                    continue;
                }
                rightmost = Some((chars[i].0, '-'));
            }
            _ => {}
        }
    }
    rightmost
}

fn parse_term(input: &str) -> Result<RelationExpression> {
    let input = input.trim();

    if input == "_this" {
        return Ok(RelationExpression::This);
    }

    // Only a stored-parent arrow has a text form. A fixed-target arrow is
    // built in code (it names an object ID no policy text can spell) and the
    // policy is stored as JSON, so `a->b->c` stays the refusal it always was:
    // existing DAC YAML and `collection.create` expressions never accepted it.
    let arrows: Vec<&str> = input.split("->").collect();
    match arrows.as_slice() {
        [tuple_relation, computed_relation] => {
            let tuple_relation = tuple_relation.trim();
            let computed_relation = computed_relation.trim();

            if tuple_relation.is_empty() {
                return Err(Error::InvalidExpression(
                    "empty tuple relation in TupleToUserset".into(),
                ));
            }
            if computed_relation.is_empty() {
                return Err(Error::InvalidExpression(
                    "empty computed relation in TupleToUserset".into(),
                ));
            }

            validate_identifier(tuple_relation)?;
            validate_identifier(computed_relation)?;

            Ok(RelationExpression::TupleToUserset {
                tuple_relation: tuple_relation.into(),
                computed_relation: computed_relation.into(),
            })
        }
        [_, _, ..] => Err(Error::InvalidExpression(
            "too many '->' in expression".into(),
        )),
        _ => {
            validate_identifier(input)?;
            Ok(RelationExpression::ComputedUserset {
                relation: input.into(),
            })
        }
    }
}

fn validate_identifier(s: &str) -> Result<()> {
    if s.is_empty() {
        return Err(Error::InvalidExpression("empty identifier".into()));
    }

    let first = s.chars().next().unwrap();
    if !first.is_ascii_alphabetic() && first != '_' {
        return Err(Error::InvalidExpression(format!(
            "identifier must start with letter or underscore: '{}'",
            s
        )));
    }

    for c in s.chars() {
        if !c.is_ascii_alphanumeric() && c != '_' {
            return Err(Error::InvalidExpression(format!(
                "invalid character '{}' in identifier: '{}'",
                c, s
            )));
        }
    }

    Ok(())
}

fn merge_union(left: RelationExpression, right: RelationExpression) -> RelationExpression {
    let mut exprs = Vec::new();

    match left {
        RelationExpression::Union(inner) => exprs.extend(inner),
        other => exprs.push(other),
    }

    match right {
        RelationExpression::Union(inner) => exprs.extend(inner),
        other => exprs.push(other),
    }

    RelationExpression::Union(exprs)
}

fn merge_intersection(left: RelationExpression, right: RelationExpression) -> RelationExpression {
    let mut exprs = Vec::new();

    match left {
        RelationExpression::Intersection(inner) => exprs.extend(inner),
        other => exprs.push(other),
    }

    match right {
        RelationExpression::Intersection(inner) => exprs.extend(inner),
        other => exprs.push(other),
    }

    RelationExpression::Intersection(exprs)
}
