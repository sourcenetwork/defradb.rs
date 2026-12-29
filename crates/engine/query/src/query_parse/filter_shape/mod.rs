//! Filter input validation: every filter a request writes is checked against
//! the input type graphql-go generates for it, with graphql-go's error text.
//!
//! graphql-go runs two checks. Validation checks what the request wrote
//! (literals), treating each variable as valid; if any literal is bad, those
//! errors are the response. Otherwise coercion checks the variables, and the
//! first bad one is the response. An aggregate's selector is checked with its
//! filter (`selector`).

mod print;
mod selector;
mod shape;
mod walk;

use std::sync::Arc;

use serde_json::{Map, Value as JsonValue};

use crate::collection_provider::CollectionProvider;
use crate::error::{QueryError, Result};
use crate::mapper::{
    AggregateTarget, Filter, FilterSource, Mutation, PathStep, Requestable, Select,
};
use schema::CollectionVersion;

pub(crate) use print::go_json;
use selector::Refusal;
use shape::{Collections, Shape};
use walk::Skips;

/// One collection-rooted thing to check: a select or a mutation.
pub(super) enum Root<'o> {
    Select(&'o Select),
    Mutation(&'o Mutation),
}

/// Checks every filter under `root`, whose collection is `collection`
/// (`None` for `_commits`), loading the other collections only when a
/// relation needs one, and then once for the request. The errors are kept
/// in `found`, so a literal error under a later root still wins over a
/// variable error under an earlier one.
pub(super) async fn check(
    found: &mut Found,
    root: Root<'_>,
    collection: Option<&CollectionVersion>,
    provider: &dyn CollectionProvider,
) -> Result<()> {
    if found.has_literal() {
        return Ok(());
    }
    let mut walk = Walk::run(&root, collection, &found.loaded);
    while walk.needs_collections() && !found.loaded_all {
        if !load_related(found, &walk.missing, provider).await? {
            found.loaded = Vec::new();
            for name in provider.list_collections().await? {
                found.loaded.extend(provider.get_collection(&name).await?);
            }
            found.loaded_all = true;
        }
        walk = Walk::run(&root, collection, &found.loaded);
    }
    found.literal = found.literal.take().or(walk.literal);
    found.variable = found.variable.take().or(walk.variable);
    Ok(())
}

/// Loads the collections a walk missed by the IDs its relations name, each as
/// its name resolves for this request. `false` when one is not found that
/// way, so only the whole list can answer.
async fn load_related(
    found: &mut Found,
    missing: &[String],
    provider: &dyn CollectionProvider,
) -> Result<bool> {
    let before = found.loaded.len();
    for id in missing {
        let Some(by_id) = provider.get_collection_by_collection_id(id).await? else {
            return Ok(false);
        };
        let Some(related) = provider.get_collection(&by_id.name).await? else {
            return Ok(false);
        };
        if related.collection_id != *id {
            return Ok(false);
        }
        found.loaded.push(related);
    }
    Ok(found.loaded.len() > before)
}

impl Root<'_> {
    /// Whether this root has a filter or a selector to check anywhere: one
    /// without has its collection not looked up for it.
    pub(super) fn needs_check(&self) -> bool {
        match self {
            Root::Select(select) => needs_check(select),
            Root::Mutation(mutation) => {
                mutation.filter.is_some() || fields_need_check(&mutation.fields)
            }
        }
    }
}

/// The errors found across a request's roots, split by check: the first
/// literal error wins, then the first variable error. The other collections
/// are loaded at most once, the first time a relation needs them.
#[derive(Default)]
pub(super) struct Found {
    literal: Option<String>,
    variable: Option<String>,
    loaded: Vec<Arc<CollectionVersion>>,
    /// `loaded` holds every collection, not only the related ones asked for.
    loaded_all: bool,
}

impl Found {
    /// Whether a literal error is known: nothing a later root holds can
    /// change the answer, so the later roots are not looked up.
    pub(super) fn has_literal(&self) -> bool {
        self.literal.is_some()
    }

    pub(super) fn into_result(self) -> Result<()> {
        match self.literal.or(self.variable) {
            Some(message) => Err(QueryError::unknown_field(message)),
            None => Ok(()),
        }
    }
}

/// One walk over one root's filters, with the collections loaded so far.
#[derive(Default)]
struct Walk {
    literal: Option<String>,
    variable: Option<String>,
    /// A relation's collection was not loaded, so its filter went unchecked.
    missed: bool,
    /// The collection IDs of the relations that were not loaded.
    missing: Vec<String>,
    /// A relation's filter went unchecked before the literal error was found,
    /// so a filter there may hold an earlier one.
    missed_before_literal: bool,
    /// A non-object filter was given where the walk could name no type.
    unnamed_not_object: bool,
}

impl Walk {
    fn run(
        root: &Root<'_>,
        collection: Option<&CollectionVersion>,
        all: &[Arc<CollectionVersion>],
    ) -> Self {
        let collections = Collections::new(all);
        let mut walk = Walk::default();
        match (root, collection) {
            (Root::Select(select), _) if select.collection_name == "_commits" => {
                walk.commits(&collections, select);
            }
            (Root::Select(select), Some(collection)) => {
                walk.select(&collections, collection, select);
            }
            (Root::Mutation(mutation), Some(collection)) => {
                let shape = Shape::Collection(collection);
                walk.filter(&collections, shape, mutation.filter.as_ref());
                walk.fields(&collections, collection, &mutation.fields, false);
            }
            _ => {}
        }
        walk.missed = collections.missed();
        walk.missing = collections.take_missing();
        // A non-object filter the walk reached but could not name (a JSON
        // list's aggregate filter) must still not run as an empty filter.
        if walk.literal.is_none() && walk.variable.is_none() && walk.unnamed_not_object {
            walk.variable = Some("filter must be an object".to_string());
        }
        walk
    }

    /// Whether a walk with every collection loaded could answer differently:
    /// a relation went unchecked, and no literal error was found before it.
    fn needs_collections(&self) -> bool {
        self.missed && (self.literal.is_none() || self.missed_before_literal)
    }

    /// `_commits`, filtered by `CommitsFilterArg`, and the commits below it.
    fn commits(&mut self, collections: &Collections<'_>, select: &Select) {
        self.filter(collections, Shape::Commits, select.filter.as_ref());
        self.commit_links(collections, select);
    }

    /// The `links` and `heads` of a commit selection (`_commits` or a
    /// collection's `_version`): Go types both as `[Commit]` with a
    /// `CommitsFilterArg` filter.
    fn commit_links(&mut self, collections: &Collections<'_>, select: &Select) {
        if let Some(name) = date_calculation(&select.fields) {
            self.literal_error(collections, || {
                format!("Cannot query field \"{name}\" on type \"Commit\".")
            });
        }
        for field in &select.fields {
            match field {
                Requestable::Select(sub)
                    if matches!(sub.collection_name.as_str(), "links" | "heads") =>
                {
                    self.commits(collections, sub);
                }
                Requestable::Aggregate(aggregate) => {
                    for target in &aggregate.targets {
                        let own = selector::check_commits(aggregate.aggregate_type, target);
                        self.commit_target(collections, target, own);
                    }
                }
                Requestable::Select(_)
                | Requestable::Field(_)
                | Requestable::Similarity(_)
                | Requestable::FullTextSearch(_)
                | Requestable::Duration(_) => {}
            }
        }
    }

    fn select<'a>(
        &mut self,
        collections: &Collections<'a>,
        collection: &'a CollectionVersion,
        select: &Select,
    ) {
        let shape = if select.is_encrypted {
            // Go generates no `encrypted_<Collection>` field for a collection
            // without an encrypted index: the missing field is the error.
            if collection.encrypted_indexes.is_empty() {
                return;
            }
            Shape::Encrypted(collection)
        } else {
            Shape::Collection(collection)
        };
        self.filter(collections, shape, select.filter.as_ref());
        // A root aggregate is parsed as a select of its collection.
        let whole = select.is_root_aggregate();
        self.fields(collections, collection, &select.fields, whole);
    }

    fn fields<'a>(
        &mut self,
        collections: &Collections<'a>,
        collection: &'a CollectionVersion,
        fields: &[Requestable],
        whole: bool,
    ) {
        for field in fields {
            match field {
                Requestable::Select(sub) if !needs_check(sub) => {}
                Requestable::Select(sub) if sub.collection_name == "GROUP" => {
                    self.select(collections, collection, sub);
                }
                Requestable::Select(sub) if sub.collection_name == "_version" => {
                    self.commit_links(collections, sub);
                }
                Requestable::Select(sub) if sub.general_join.is_some() => {
                    if let Some(related) = collections.named(&sub.collection_name) {
                        self.select(collections, related, sub);
                    }
                }
                Requestable::Select(sub) => {
                    let related = collection
                        .field_by_name(&sub.collection_name)
                        .filter(|f| f.kind.is_relation())
                        .and_then(|f| collections.related(collection, &f.kind));
                    if let Some(related) = related {
                        self.select(collections, related, sub);
                    }
                }
                Requestable::Aggregate(aggregate) => {
                    for target in &aggregate.targets {
                        if !selector::needs_check(aggregate.aggregate_type, target) {
                            continue;
                        }
                        let own = selector::check(
                            collections,
                            collection,
                            aggregate.aggregate_type,
                            target,
                            fields,
                            whole,
                        );
                        self.target(collections, collection, target, own, whole);
                    }
                }
                Requestable::Duration(duration) => {
                    if let Some(error) =
                        selector::duration_field_error(collection, &duration.written)
                    {
                        self.literal_error(collections, || error);
                    }
                }
                Requestable::Field(field) if field.name == "DURATION" => {
                    if let Some(error) = selector::bare_duration_error(collection) {
                        self.literal_error(collections, || error);
                    }
                }
                Requestable::Field(_)
                | Requestable::Similarity(_)
                | Requestable::FullTextSearch(_) => {}
            }
        }
    }

    /// An aggregate's selector: the errors `own` found in its keys, then its
    /// filter's, reported together as graphql-go reports one argument.
    fn target<'a>(
        &mut self,
        collections: &Collections<'a>,
        collection: &'a CollectionVersion,
        target: &AggregateTarget,
        own: Refusal,
        whole: bool,
    ) {
        let filter = target.filter.as_ref();
        let shape =
            filter.and_then(|_| target_shape(collections, collection, &target.host_name, whole));
        let mut messages = match own {
            Refusal::Argument(error) => {
                self.literal_error(collections, || error);
                return;
            }
            Refusal::Selector(messages) if messages.is_empty() => {
                if let Some(shape) = shape {
                    self.filter(collections, shape, filter);
                }
                return;
            }
            Refusal::Selector(messages) => messages,
        };
        let Some(written) = &target.written else {
            return;
        };
        if let Some(name) = &written.variable {
            if let Some((filter, shape)) = filter.zip(shape) {
                messages.extend(in_filter(if filter.not_object_value().is_some() {
                    walk::not_object(shape).into_iter().collect()
                } else {
                    walk::variable_fields(collections, shape, filter.conditions())
                }));
            }
            self.variable_error(name, &written.printed, messages);
            return;
        }
        if let Some((filter, shape)) = filter.zip(shape) {
            if !matches!(filter.source(), FilterSource::Variable(_)) {
                let skips = Skips::new(filter.source().variable_positions());
                messages.extend(in_filter(walk::literal_fields(
                    collections,
                    shape,
                    filter.conditions(),
                    &mut Vec::new(),
                    &skips,
                )));
            }
        }
        self.literal_error(collections, || {
            argument(&target.host_name, &written.printed, messages)
        });
    }

    /// The selector of an aggregate over commits: what `own` found in it,
    /// worded as the selector of any aggregate is. Commits have no filter to
    /// check beside it.
    fn commit_target(
        &mut self,
        collections: &Collections<'_>,
        target: &AggregateTarget,
        own: Refusal,
    ) {
        let messages = match own {
            Refusal::Argument(error) => {
                self.literal_error(collections, || error);
                return;
            }
            Refusal::Selector(messages) if messages.is_empty() => return,
            Refusal::Selector(messages) => messages,
        };
        let Some(written) = &target.written else {
            return;
        };
        match &written.variable {
            Some(name) => self.variable_error(name, &written.printed, messages),
            None => self.literal_error(collections, || {
                argument(&target.host_name, &written.printed, messages)
            }),
        }
    }

    /// Keeps the first literal error.
    fn literal_error<F>(&mut self, collections: &Collections<'_>, error: F)
    where
        F: FnOnce() -> String,
    {
        if self.literal.is_none() {
            self.missed_before_literal = collections.missed();
            self.literal = Some(error());
        }
    }

    fn filter(&mut self, collections: &Collections<'_>, shape: Shape<'_>, filter: Option<&Filter>) {
        let Some(filter) = filter else {
            return;
        };
        if let Some(value) = filter.not_object_value() {
            let messages: Vec<String> = walk::not_object(shape).into_iter().collect();
            self.unnamed_not_object |= messages.is_empty();
            match filter.source() {
                FilterSource::Variable(name) => {
                    self.variable_error(name, &go_json(value), messages);
                }
                FilterSource::SelectorVariable(name) => {
                    let printed = filter.enclosing().map(|e| e.printed.as_str());
                    self.variable_error(name, printed.unwrap_or_default(), in_filter(messages));
                }
                FilterSource::Literal | FilterSource::LiteralWithVariables(_) => {}
            }
            return;
        }
        let conditions = filter.conditions();
        match filter.source() {
            FilterSource::Literal | FilterSource::LiteralWithVariables(_) => {
                let positions = filter.source().variable_positions();
                if self.literal.is_none() {
                    let skips = Skips::new(positions);
                    let messages = walk::literal_fields(
                        collections,
                        shape,
                        conditions,
                        &mut Vec::new(),
                        &skips,
                    );
                    if !messages.is_empty() {
                        self.literal_error(collections, || match filter.enclosing() {
                            Some(enclosing) => {
                                argument(&enclosing.name, &enclosing.printed, in_filter(messages))
                            }
                            None => {
                                argument("filter", &print::literal(conditions, positions), messages)
                            }
                        });
                    }
                }
                for position in positions {
                    let Some((at, whole_list)) = walk::shape_at(collections, shape, &position.path)
                    else {
                        continue;
                    };
                    let Some(value) = lookup(conditions, &position.path) else {
                        continue;
                    };
                    let messages = if whole_list {
                        walk::variable_list(collections, at, value)
                    } else {
                        walk::variable(collections, at, value)
                    };
                    self.variable_error(&position.name, &go_json(value), messages);
                }
            }
            FilterSource::Variable(name) => {
                let messages = walk::variable_fields(collections, shape, conditions);
                let printed = go_json(&JsonValue::Object(conditions.clone()));
                self.variable_error(name, &printed, messages);
            }
            FilterSource::SelectorVariable(name) => {
                let messages = in_filter(walk::variable_fields(collections, shape, conditions));
                let printed = filter
                    .enclosing()
                    .map(|e| e.printed.clone())
                    .unwrap_or_default();
                self.variable_error(name, &printed, messages);
            }
        }
    }

    fn variable_error(&mut self, name: &str, printed: &str, messages: Vec<String>) {
        if self.variable.is_none() && !messages.is_empty() {
            self.variable = Some(format!(
                "Variable \"${name}\" got invalid value {printed}.\n{}",
                messages.join("\n")
            ));
        }
    }
}

/// The first date calculation selected of a commit, or of a group of commits,
/// which hold no dates to calculate with.
fn date_calculation(fields: &[Requestable]) -> Option<&'static str> {
    fields.iter().find_map(|field| match field {
        Requestable::Duration(_) => Some("DURATION"),
        Requestable::Aggregate(aggregate) if aggregate.aggregate_type.is_date_extreme() => {
            Some(aggregate.aggregate_type.as_str())
        }
        Requestable::Select(sub) if sub.collection_name == "GROUP" => date_calculation(&sub.fields),
        _ => None,
    })
}

/// Whether `select` or anything selected below it carries a filter or a
/// selector to check: a subtree without one is not walked, so its relations
/// are never looked up.
fn needs_check(select: &Select) -> bool {
    select.filter.is_some() || fields_need_check(&select.fields)
}

fn fields_need_check(fields: &[Requestable]) -> bool {
    fields.iter().any(|field| match field {
        Requestable::Select(sub) => needs_check(sub),
        Requestable::Aggregate(aggregate) => aggregate
            .targets
            .iter()
            .any(|target| selector::needs_check(aggregate.aggregate_type, target)),
        Requestable::Duration(_) => true,
        Requestable::Field(field) => field.name == "DURATION",
        Requestable::Similarity(_) | Requestable::FullTextSearch(_) => false,
    })
}

/// The block an aggregate target's `filter` is checked against: the host
/// collection itself (a top-level aggregate, `GROUP`), a relation's
/// collection, or a scalar list's element filter.
fn target_shape<'a>(
    collections: &Collections<'a>,
    collection: &'a CollectionVersion,
    host: &str,
    whole: bool,
) -> Option<Shape<'a>> {
    if whole || host == "GROUP" {
        return Some(Shape::Collection(collection));
    }
    let field = collection.field_by_name(host)?;
    if field.kind.is_relation() {
        return collections
            .related(collection, &field.kind)
            .map(Shape::Collection);
    }
    Some(Collections::scalar_filter(&field.kind))
}

fn argument(name: &str, printed: &str, messages: Vec<String>) -> String {
    format!(
        "Argument \"{name}\" has invalid value {printed}.\n{}",
        messages.join("\n")
    )
}

fn in_filter(messages: Vec<String>) -> Vec<String> {
    messages
        .into_iter()
        .map(|message| format!("In field \"filter\": {message}"))
        .collect()
}

fn lookup<'v>(conditions: &'v Map<String, JsonValue>, path: &[PathStep]) -> Option<&'v JsonValue> {
    let (first, rest) = path.split_first()?;
    let PathStep::Key(key) = first else {
        return None;
    };
    let mut value = conditions.get(key)?;
    for step in rest {
        value = match step {
            PathStep::Key(key) => value.get(key)?,
            PathStep::Index(index) => value.get(*index)?,
        };
    }
    Some(value)
}
