use sqlparser::ast::{Expr, SetExpr};

use super::{bind::bound_column, predicates::conjuncts, resolved_ident, CatalogQuery, CellKind};

/// The columns a virtual catalog relation has, in the order `SELECT *` emits
/// them.
pub(super) fn relation_columns(relation: &str) -> Option<&'static [(&'static str, CellKind)]> {
    Some(match relation {
        "information_schema.tables" => &[
            ("table_schema", CellKind::Text),
            ("table_name", CellKind::Text),
            ("table_type", CellKind::Text),
        ],
        "information_schema.columns" => &[
            ("table_schema", CellKind::Text),
            ("table_name", CellKind::Text),
            ("column_name", CellKind::Text),
            ("ordinal_position", CellKind::Int),
            ("data_type", CellKind::Text),
            ("is_nullable", CellKind::Text),
        ],
        "information_schema.table_constraints" => &[
            ("constraint_name", CellKind::Text),
            ("table_schema", CellKind::Text),
            ("table_name", CellKind::Text),
            ("constraint_type", CellKind::Text),
        ],
        "information_schema.constraint_column_usage" => &[
            ("constraint_name", CellKind::Text),
            ("table_schema", CellKind::Text),
            ("table_name", CellKind::Text),
        ],
        "pg_catalog.pg_class" => &[
            ("relname", CellKind::Text),
            ("relkind", CellKind::Text),
            ("relrowsecurity", CellKind::Bool),
            ("relnamespace", CellKind::Int),
        ],
        "pg_catalog.pg_namespace" => &[
            ("nspname", CellKind::Text),
            ("oid", CellKind::Int),
            ("nspowner", CellKind::Int),
        ],
        "pg_catalog.pg_user" => &[("usesysid", CellKind::Int)],
        "pg_catalog.pg_enum" => &[
            ("enumtypid", CellKind::Int),
            ("enumlabel", CellKind::Text),
            ("enumsortorder", CellKind::Int),
        ],
        "pg_catalog.pg_sequences" => &[
            ("schemaname", CellKind::Text),
            ("sequencename", CellKind::Text),
            ("start_value", CellKind::Int),
            ("min_value", CellKind::Int),
            ("max_value", CellKind::Int),
            ("increment_by", CellKind::Int),
            ("cycle", CellKind::Bool),
            ("cache_size", CellKind::Int),
        ],
        "pg_catalog.pg_roles" => &[
            ("rolname", CellKind::Text),
            ("rolinherit", CellKind::Bool),
            ("rolcreatedb", CellKind::Bool),
            ("rolcreaterole", CellKind::Bool),
        ],
        "pg_catalog.pg_policies" => &[
            ("schemaname", CellKind::Text),
            ("tablename", CellKind::Text),
            ("policyname", CellKind::Text),
            ("permissive", CellKind::Text),
            ("roles", CellKind::Text),
            ("cmd", CellKind::Text),
            ("qual", CellKind::Text),
            ("with_check", CellKind::Text),
        ],
        "pg_catalog.pg_indexes" => &[
            ("schemaname", CellKind::Text),
            ("tablename", CellKind::Text),
            ("indexname", CellKind::Text),
        ],
        // The probe's producer emits only these: the rest of the join's
        // operands are conditions, not columns of an answer.
        "pg_catalog.pg_index" => &[
            ("indrelid", CellKind::Int),
            ("indkey", CellKind::Text),
            ("indisprimary", CellKind::Bool),
        ],
        // `attrelid` and `attnum` are the join's operands; the probe projects
        // only `attname`.
        "pg_catalog.pg_attribute" => &[
            ("attrelid", CellKind::Int),
            ("attname", CellKind::Text),
            ("attnum", CellKind::Int),
        ],
        "pg_catalog.pg_type" => &[("oid", CellKind::Int), ("typname", CellKind::Text)],
        _ => return None,
    })
}

// Only pg_catalog is implicitly searched. An information_schema relation
// needs its schema even when its name matches a discovery query.
fn catalog_relation(name: &sqlparser::ast::ObjectName) -> Option<&'static str> {
    let (schema, table) = match name.0.as_slice() {
        [table] => (None, table),
        [schema, table] => (Some(resolved_ident(schema.as_ident()?)), table),
        _ => return None,
    };
    catalog_relation_for(schema.as_deref(), &resolved_ident(table.as_ident()?))
}

fn catalog_relation_for(schema: Option<&str>, table: &str) -> Option<&'static str> {
    let full = match table {
        "tables" => "information_schema.tables",
        "columns" => "information_schema.columns",
        "table_constraints" => "information_schema.table_constraints",
        "constraint_column_usage" => "information_schema.constraint_column_usage",
        "pg_class" => "pg_catalog.pg_class",
        "pg_namespace" => "pg_catalog.pg_namespace",
        "pg_user" => "pg_catalog.pg_user",
        "pg_enum" => "pg_catalog.pg_enum",
        "pg_sequences" => "pg_catalog.pg_sequences",
        "pg_roles" => "pg_catalog.pg_roles",
        "pg_policies" => "pg_catalog.pg_policies",
        "pg_indexes" => "pg_catalog.pg_indexes",
        "pg_index" => "pg_catalog.pg_index",
        "pg_attribute" => "pg_catalog.pg_attribute",
        "pg_type" => "pg_catalog.pg_type",
        _ => return None,
    };
    (full.split_once('.')?.0 == schema.unwrap_or("pg_catalog")).then_some(full)
}

fn catalog_schema_name(schema: &str) -> bool {
    matches!(schema, "pg_catalog" | "information_schema")
}

pub(super) fn is_catalog_schema(schema: &sqlparser::ast::ObjectNamePart) -> bool {
    schema
        .as_ident()
        .is_some_and(|ident| catalog_schema_name(&resolved_ident(ident)))
}

pub(super) fn is_catalog_relation(name: &sqlparser::ast::ObjectName) -> bool {
    match name.0.as_slice() {
        [_] => catalog_relation(name).is_some(),
        // Explicit system schemas also own unsupported and database-qualified relations.
        [.., schema, _] => is_catalog_schema(schema),
        [] => false,
    }
}

// Neither SELECT INTO nor TABLE reports a relation to pre_visit_relation.
// A set operation's operands do not get their own query visit.
pub(super) fn has_catalog_target(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select
            .into
            .as_ref()
            .is_some_and(|into| is_catalog_relation(&into.name)),
        SetExpr::Table(table) => match &table.schema_name {
            Some(schema) => catalog_schema_name(schema),
            None => table
                .table_name
                .as_deref()
                .is_some_and(|name| catalog_relation_for(None, name).is_some()),
        },
        SetExpr::SetOperation { left, right, .. } => {
            has_catalog_target(left) || has_catalog_target(right)
        }
        _ => false,
    }
}

/// A `FROM` source: the name it is referred to by and the catalog relation it
/// reads.
#[derive(Clone)]
pub(super) struct Source {
    pub(super) key: String,
    pub(super) relation: &'static str,
    /// The slot prefix the row producer uses, when it differs from the
    /// statement's alias.
    pub(super) slot_prefix: Option<&'static str>,
}

impl Source {
    pub(super) fn from_table(factor: &sqlparser::ast::TableFactor) -> Option<Self> {
        let sqlparser::ast::TableFactor::Table {
            name,
            alias,
            args: None,
            with_hints,
            with_ordinality: false,
            sample: None,
            ..
        } = factor
        else {
            return None;
        };
        // A column alias list renames columns the plan describes by their
        // original names.
        if !with_hints.is_empty()
            || alias
                .as_ref()
                .is_some_and(|alias| !alias.columns.is_empty())
        {
            return None;
        }
        let relation = catalog_relation(name)?;
        let key = alias
            .as_ref()
            .map(|alias| resolved_ident(&alias.name))
            .unwrap_or_else(|| relation.rsplit('.').next().unwrap().to_owned());
        Some(Self {
            key,
            relation,
            slot_prefix: None,
        })
    }

    /// pg_type's full column set, which the array bootstrap reads beyond the
    /// two columns a plain type read projects.
    pub(super) fn array_kind(&self, column: &str) -> Option<CellKind> {
        match column {
            "oid" | "typelem" | "typarray" => Some(CellKind::Int),
            "typname" | "typcategory" => Some(CellKind::Text),
            _ => None,
        }
    }

    /// The row slot a column reads. It is keyed by the relation, not by the
    /// statement's alias, so the handler's rows are the same whatever a
    /// statement calls its sources.
    pub(super) fn slot(&self, column: &str) -> String {
        let prefix = self
            .slot_prefix
            .unwrap_or_else(|| self.relation.rsplit('.').next().unwrap());
        format!("{prefix}.{column}")
    }

    pub(super) fn kind(&self, column: &str) -> Option<CellKind> {
        relation_columns(self.relation)?
            .iter()
            .find(|(name, _)| *name == column)
            .map(|(_, kind)| *kind)
    }
}

/// The named relation(s) a `FROM` names, and the kind they answer.
pub(super) fn sources_of(select: &sqlparser::ast::Select) -> Option<(CatalogQuery, Vec<Source>)> {
    let [from] = select.from.as_slice() else {
        return None;
    };
    if from.joins.is_empty() {
        let primary = Source::from_table(&from.relation)?;
        let kind = match primary.relation {
            "information_schema.tables" => CatalogQuery::InfoSchemaTables,
            "information_schema.columns" => CatalogQuery::InfoSchemaColumns,
            "pg_catalog.pg_indexes" => CatalogQuery::PgIndexes,
            "pg_catalog.pg_sequences" | "pg_catalog.pg_roles" | "pg_catalog.pg_policies" => {
                CatalogQuery::EmptyRegistry
            }
            "pg_catalog.pg_type" => CatalogQuery::PgTypes,
            // A join's sides are not one relation's rows.
            _ => return None,
        };
        return Some((kind, vec![primary]));
    }
    if let [labels, namespace] = from.joins.as_slice() {
        let sources = vec![
            Source::from_table(&from.relation)?,
            Source::from_table(&labels.relation)?,
            Source::from_table(&namespace.relation)?,
        ];
        let [types, enums, schemas] = sources.as_slice() else {
            return None;
        };
        if types.relation != "pg_catalog.pg_type"
            || enums.relation != "pg_catalog.pg_enum"
            || schemas.relation != "pg_catalog.pg_namespace"
            || types.key == enums.key
            || types.key == schemas.key
            || enums.key == schemas.key
        {
            return None;
        }
        equijoin(
            inner_on(labels)?,
            &sources[..2],
            types,
            "oid",
            enums,
            "enumtypid",
        )?;
        equijoin(
            inner_on(namespace)?,
            &sources,
            schemas,
            "oid",
            types,
            "typnamespace",
        )?;
        return Some((CatalogQuery::EmptyRegistry, sources));
    }
    let [join] = from.joins.as_slice() else {
        return None;
    };
    let primary = Source::from_table(&from.relation)?;
    let joined = Source::from_table(&join.relation)?;
    // Only an inner join with an `ON` condition is this shape: an outer join
    // has rows neither side emits, and a cross join has no link at all.
    let condition = inner_on(join)?;
    if primary.key == joined.key {
        return None;
    }
    let discovery = match (primary.relation, joined.relation) {
        ("pg_catalog.pg_class", "pg_catalog.pg_namespace") => {
            Some((CatalogQuery::Relations, "relnamespace", "oid"))
        }
        ("pg_catalog.pg_namespace", "pg_catalog.pg_user") => {
            Some((CatalogQuery::Namespaces, "nspowner", "usesysid"))
        }
        _ => None,
    };
    if let Some((kind, left, right)) = discovery {
        let sources = vec![primary, joined];
        equijoin(condition, &sources, &sources[0], left, &sources[1], right)?;
        return Some((kind, sources));
    }
    // Only foreign-key discovery: the two information_schema relations,
    // equijoined on the constraint name.
    if primary.relation == "information_schema.table_constraints"
        && joined.relation == "information_schema.constraint_column_usage"
    {
        equijoin(
            condition,
            &[primary.clone(), joined.clone()],
            &primary,
            "constraint_name",
            &joined,
            "constraint_name",
        )?;
        return Some((CatalogQuery::ForeignKeys, vec![primary, joined]));
    }
    if primary.relation == "information_schema.constraint_column_usage"
        && joined.relation == "information_schema.table_constraints"
    {
        equijoin(
            condition,
            &[primary.clone(), joined.clone()],
            &joined,
            "constraint_name",
            &primary,
            "constraint_name",
        )?;
        return Some((CatalogQuery::ForeignKeys, vec![primary, joined]));
    }
    // The composite-PK probe joins the index to its attributes through the
    // relation OID and matches the attribute number against the index's key
    // array: both conjuncts are the shape, not one of them.
    let index_and_attribute = matches!(
        (primary.relation, joined.relation),
        ("pg_catalog.pg_index", "pg_catalog.pg_attribute")
            | ("pg_catalog.pg_attribute", "pg_catalog.pg_index")
    );
    if index_and_attribute {
        let (index, attribute) = if primary.relation == "pg_catalog.pg_index" {
            (&primary, &joined)
        } else {
            (&joined, &primary)
        };
        key_membership_join(condition, index, attribute)?;
        // The probe reads one table's keys; without a `::regclass` literal it
        // names no table and the answer would be empty for every table.
        return Some((CatalogQuery::PkColumns, vec![primary, joined]));
    }
    None
}

/// Require `condition` to be exactly the relation-OID equijoin and the
/// attribute-number key-membership test between an index and its attributes.
fn key_membership_join(condition: &Expr, index: &Source, attribute: &Source) -> Option<()> {
    let mut equijoin = false;
    let mut membership = false;
    for part in conjuncts(condition) {
        match part {
            Expr::BinaryOp {
                left,
                op: sqlparser::ast::BinaryOperator::Eq,
                right,
            } => {
                let same = |a: &Source, ac: &str, b: &Source, bc: &str| {
                    bound_column(left, std::slice::from_ref(a), ac).is_some()
                        && bound_column(right, std::slice::from_ref(b), bc).is_some()
                };
                if same(index, "indrelid", attribute, "attrelid")
                    || same(attribute, "attrelid", index, "indrelid")
                {
                    equijoin = true;
                    continue;
                }
                return None;
            }
            // `a.attnum = ANY(i.indkey)`: the attribute's number against the
            // index's key array, both bound to the sides they name.
            Expr::AnyOp {
                left,
                compare_op: sqlparser::ast::BinaryOperator::Eq,
                right,
                ..
            } => {
                bound_column(left, std::slice::from_ref(attribute), "attnum")?;
                bound_column(right, std::slice::from_ref(index), "indkey")?;
                membership = true;
            }
            _ => return None,
        }
    }
    (equijoin && membership).then_some(())
}

fn inner_on(join: &sqlparser::ast::Join) -> Option<&Expr> {
    use sqlparser::ast::{JoinConstraint::On, JoinOperator};
    if join.global {
        return None;
    }
    match &join.join_operator {
        JoinOperator::Join(On(condition)) | JoinOperator::Inner(On(condition)) => Some(condition),
        _ => None,
    }
}

/// Require `condition` to be exactly `left.left_column = right.right_column`,
/// in the statement's conjunct order.
fn equijoin(
    condition: &Expr,
    sources: &[Source],
    left: &Source,
    left_column: &str,
    right: &Source,
    right_column: &str,
) -> Option<()> {
    let parts = conjuncts(condition);
    let [only] = parts.as_slice() else {
        return None;
    };
    let Expr::BinaryOp {
        left: lhs,
        op: sqlparser::ast::BinaryOperator::Eq,
        right: rhs,
    } = only
    else {
        return None;
    };
    // Each operand binds against every visible input before its side is
    // checked, so an unqualified name both relations own is ambiguous.
    let same = |a: &Source, ac: &str, b: &Source, bc: &str| {
        let binds = |expr: &Expr, source: &Source, column: &str| {
            if source.relation == "pg_catalog.pg_type" && column == "typnamespace" {
                // Join-only column: do not expand the public pg_type wildcard.
                return matches!(super::peel_nested(expr), Expr::CompoundIdentifier(parts) if matches!(parts.as_slice(), [key, name] if resolved_ident(key) == source.key && resolved_ident(name) == column));
            }
            bound_column(expr, sources, column).is_some_and(|(slot, _)| slot == source.slot(column))
        };
        binds(lhs, a, ac) && binds(rhs, b, bc)
    };
    if same(left, left_column, right, right_column) || same(right, right_column, left, left_column)
    {
        Some(())
    } else {
        None
    }
}
