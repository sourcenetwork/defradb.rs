//! The parsed form of the request texts a node was sent, kept so a text with
//! variables is parsed once, not once per request.
//!
//! What a text parses to depends on the text alone. Whether its variables fit
//! the arguments they fill depends on the schema too, so a text remembers the
//! schema builds it passed the check against, and a request that sees another
//! build checks it again (`proofs/tla/ParsedText.tla`). Everything else a
//! request brings (its variables, its operation name, its limits) is applied
//! to the parsed form per request, and an answer is never kept.

use std::collections::BTreeMap;
use std::mem::size_of;
use std::sync::Arc;
#[cfg(feature = "introspection")]
use std::sync::Weak;

use graphql_parser::query::{
    Definition, Directive, Document, OperationDefinition, Selection, SelectionSet, Type,
    TypeCondition, Value, VariableDefinition,
};
#[cfg(feature = "introspection")]
use regolith::sync::Atom;

#[cfg(feature = "introspection")]
use super::introspection::IntrospectionSchema;

/// The most bytes the parsed texts of one node are charged: some hundreds of
/// ordinary requests. Texts past it push the oldest out.
const BUDGET: usize = 2 << 20;

#[cfg(feature = "introspection")]
/// The schema builds a text remembers passing the check against. A node
/// serves up to three at once with no change between them: one per way a
/// request proves the schema it sees (`introspection::cache`).
const BUILDS: usize = 3;

/// One parsed text.
pub(crate) struct ParsedText {
    pub(crate) document: Text,
    /// Whether an operation declares variables, so the text has a check that
    /// depends on the schema.
    pub(crate) declares_variables: bool,
    #[cfg(feature = "introspection")]
    /// The schema builds the variables last passed the check against, newest
    /// first. Weak, so a text keeps no replaced schema alive; its allocation
    /// stays reserved, so another build never has its address.
    checked: Atom<[Weak<IntrospectionSchema>; BUILDS]>,
}

impl ParsedText {
    fn new(document: Text) -> Self {
        let declares_variables = document.definitions.iter().any(|definition| {
            matches!(definition, Definition::Operation(operation) if !variables(operation).is_empty())
        });
        Self {
            document,
            declares_variables,
            #[cfg(feature = "introspection")]
            checked: Atom::new(Default::default()),
        }
    }

    #[cfg(feature = "introspection")]
    /// Whether the variables passed the check against `schema`.
    pub(crate) fn checked_against(&self, schema: &Arc<IntrospectionSchema>) -> bool {
        self.checked.peek(|builds| {
            builds
                .iter()
                .any(|build| std::ptr::eq(build.as_ptr(), Arc::as_ptr(schema)))
        })
    }

    #[cfg(feature = "introspection")]
    /// Remembers that the variables passed the check against `schema`.
    pub(crate) fn passed(&self, schema: &Arc<IntrospectionSchema>) {
        self.checked
            .rcu(|[newest, older, _]| [Arc::downgrade(schema), newest.clone(), older.clone()]);
    }

    /// The bytes held for this text, which the cache holds twice: as the key
    /// and in the eviction order.
    fn bytes(&self, text: &str) -> usize {
        2 * text.len() + size_of::<Self>() + document_bytes(&self.document)
    }
}

/// The parsed texts, by the exact text.
pub(crate) struct ParsedTexts {
    texts: inputs::Cache<String, Arc<ParsedText>>,
    #[cfg(test)]
    parses: std::sync::atomic::AtomicU64,
}

impl Default for ParsedTexts {
    fn default() -> Self {
        Self::with_budget(BUDGET)
    }
}

impl ParsedTexts {
    pub(super) fn with_budget(budget: usize) -> Self {
        Self {
            texts: inputs::Cache::new(budget, None),
            #[cfg(test)]
            parses: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// `text` parsed, now or by an earlier request. Only a text that declares
    /// variables is kept: any other holds its values, so it seldom comes back,
    /// and a `$` in a literal must not push out the ones that do.
    pub(crate) fn parse(&self, text: &String) -> crate::Result<Arc<ParsedText>> {
        if let Some(kept) = self.texts.get(text, 0) {
            return Ok(kept);
        }
        #[cfg(test)]
        self.parses
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let document = crate::query_parse::parse_document(text)?.into_static();
        let parsed = Arc::new(ParsedText::new(document));
        if parsed.declares_variables {
            self.texts.insert(
                text.clone(),
                parsed.clone(),
                parsed.bytes(text),
                0,
                self.texts.generation(),
            );
        }
        Ok(parsed)
    }

    #[cfg(test)]
    pub(super) fn parse_count(&self) -> u64 {
        self.parses.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn held(&self) -> (usize, usize) {
        (self.texts.len(), self.texts.bytes())
    }
}

type Text = Document<'static, String>;

fn variables<'a>(
    operation: &'a OperationDefinition<'static, String>,
) -> &'a [VariableDefinition<'static, String>] {
    match operation {
        OperationDefinition::Query(query) => &query.variable_definitions,
        OperationDefinition::Mutation(mutation) => &mutation.variable_definitions,
        OperationDefinition::Subscription(subscription) => &subscription.variable_definitions,
        OperationDefinition::SelectionSet(_) => &[],
    }
}

/// The bytes `document` holds in memory.
fn document_bytes(document: &Text) -> usize {
    let mut bytes = document.definitions.capacity() * size_of::<Definition<'static, String>>();
    for definition in &document.definitions {
        let (name, directives, selections) = match definition {
            Definition::Fragment(fragment) => {
                let TypeCondition::On(on) = &fragment.type_condition;
                bytes += on.capacity();
                (
                    Some(&fragment.name),
                    &fragment.directives,
                    &fragment.selection_set,
                )
            }
            Definition::Operation(operation) => {
                for variable in variables(operation) {
                    bytes += size_of::<VariableDefinition<'static, String>>()
                        + variable.name.capacity()
                        + type_bytes(&variable.var_type)
                        + variable.default_value.as_ref().map_or(0, value_bytes);
                }
                match operation {
                    OperationDefinition::SelectionSet(selections) => {
                        bytes += selections_bytes(selections);
                        continue;
                    }
                    OperationDefinition::Query(query) => {
                        (query.name.as_ref(), &query.directives, &query.selection_set)
                    }
                    OperationDefinition::Mutation(mutation) => (
                        mutation.name.as_ref(),
                        &mutation.directives,
                        &mutation.selection_set,
                    ),
                    OperationDefinition::Subscription(subscription) => (
                        subscription.name.as_ref(),
                        &subscription.directives,
                        &subscription.selection_set,
                    ),
                }
            }
        };
        bytes += name.map_or(0, String::capacity)
            + directives_bytes(directives)
            + selections_bytes(selections);
    }
    bytes
}

fn selections_bytes(set: &SelectionSet<'static, String>) -> usize {
    let mut bytes = set.items.capacity() * size_of::<Selection<'static, String>>();
    for selection in &set.items {
        bytes += match selection {
            Selection::Field(field) => {
                field.alias.as_ref().map_or(0, String::capacity)
                    + field.name.capacity()
                    + arguments_bytes(&field.arguments)
                    + directives_bytes(&field.directives)
                    + selections_bytes(&field.selection_set)
            }
            Selection::FragmentSpread(spread) => {
                spread.fragment_name.capacity() + directives_bytes(&spread.directives)
            }
            Selection::InlineFragment(inline) => {
                let on = match &inline.type_condition {
                    Some(TypeCondition::On(on)) => on.capacity(),
                    None => 0,
                };
                on + directives_bytes(&inline.directives) + selections_bytes(&inline.selection_set)
            }
        };
    }
    bytes
}

fn directives_bytes(directives: &Vec<Directive<'static, String>>) -> usize {
    directives.capacity() * size_of::<Directive<'static, String>>()
        + directives
            .iter()
            .map(|directive| directive.name.capacity() + arguments_bytes(&directive.arguments))
            .sum::<usize>()
}

fn arguments_bytes(arguments: &Vec<(String, Value<'static, String>)>) -> usize {
    arguments.capacity() * size_of::<(String, Value<'static, String>)>()
        + arguments
            .iter()
            .map(|(name, value)| name.capacity() + value_bytes(value))
            .sum::<usize>()
}

fn value_bytes(value: &Value<'static, String>) -> usize {
    match value {
        Value::Variable(text) | Value::Enum(text) | Value::String(text) => text.capacity(),
        Value::List(items) => {
            items.capacity() * size_of::<Value<'static, String>>()
                + items.iter().map(value_bytes).sum::<usize>()
        }
        Value::Object(fields) => object_bytes(fields),
        Value::Int(_) | Value::Float(_) | Value::Boolean(_) | Value::Null => 0,
    }
}

/// A tree node has room for eleven entries however few it holds, and every
/// node but the root is at least five full.
fn object_bytes(fields: &BTreeMap<String, Value<'static, String>>) -> usize {
    const NODE: usize = 12 * size_of::<(String, Value<'static, String>)>();
    fields.len().div_ceil(5) * NODE
        + fields
            .iter()
            .map(|(name, value)| name.capacity() + value_bytes(value))
            .sum::<usize>()
}

fn type_bytes(ty: &Type<'static, String>) -> usize {
    match ty {
        Type::NamedType(name) => name.capacity(),
        Type::ListType(inner) | Type::NonNullType(inner) => {
            size_of::<Type<'static, String>>() + type_bytes(inner)
        }
    }
}

#[cfg(test)]
#[path = "parsed_texts_tests.rs"]
mod tests;
