use std::ops::ControlFlow;

use pgwire::error::{PgWireError, PgWireResult};
use schema::{FieldKind, ScalarKind};
use sqlparser::ast::{Expr, Query, Select, Visit, Visitor};

use super::{bind, pg_error, DefraQueryHandler, JoinSource};
use crate::bridge::{join, FieldTypeMap, SqlStatement};

/// Resolve names against all fields, not just those with scalar coercion hints.
/// Describe and Execute must both reject invalid names before reading any rows.
pub(super) fn hints(sources: &[JoinSource<'_>], expr: &Expr) -> PgWireResult<Vec<FieldTypeMap>> {
    let mut scope = PredicateScope {
        sources,
        types: vec![FieldTypeMap::default(); sources.len()],
        pattern: None,
    };
    match expr.visit(&mut scope) {
        ControlFlow::Continue(()) => Ok(scope.types),
        ControlFlow::Break(error) => Err(error),
    }
}

struct PredicateScope<'bind, 'query> {
    sources: &'bind [JoinSource<'query>],
    types: Vec<FieldTypeMap>,
    pattern: Option<&'static str>,
}

impl Visitor for PredicateScope<'_, '_> {
    type Break = PgWireError;

    // Refuse at the query boundary, not at its enclosing expression.
    // In particular, the left operand of IN belongs to the outer scope.
    fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<Self::Break> {
        ControlFlow::Break(pg_error(
            "42601",
            "unsupported SQL: subquery in JOIN predicate".into(),
        ))
    }

    fn pre_visit_expr(&mut self, part: &Expr) -> ControlFlow<Self::Break> {
        match self.resolve(part) {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => ControlFlow::Break(error),
        }
    }
}

impl PredicateScope<'_, '_> {
    fn resolve(&mut self, part: &Expr) -> PgWireResult<()> {
        let sources = self.sources;
        // A pattern operator's first child is its column, not its pattern.
        let pattern = self.pattern.take();
        let (source, field) = match part {
            Expr::Like { .. } | Expr::ILike { .. } => {
                self.pattern = Some(if matches!(part, Expr::Like { .. }) {
                    "LIKE"
                } else {
                    "ILIKE"
                });
                return Ok(());
            }
            Expr::Identifier(name) => (
                bind::unqualified_source(sources, &name.value)?.unwrap_or(0),
                &name.value,
            ),
            Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
                let table = join::qualifier(parts[..parts.len() - 1].iter());
                let field = &parts[parts.len() - 1].value;
                (bind::qualified_source(sources, &table, field)?, field)
            }
            _ => return Ok(()),
        };
        let field = bind::resolve_field(&sources[source], field)?;
        let kind = match &field.kind {
            FieldKind::Scalar(kind) => *kind,
            _ => ScalarKind::None,
        };
        if let Some(operator) = pattern {
            if !matches!(
                kind.base_kind(),
                ScalarKind::NillableString | ScalarKind::NillableBlob
            ) {
                let ty = crate::types::field_kind_to_pg_type(&field.kind);
                return Err(pg_error(
                    "42883",
                    format!(
                        "operator does not exist: {} {operator} text",
                        crate::encode::pg_type_name(&ty)
                    ),
                ));
            }
        }
        self.types[source].insert(field.name.clone(), kind);
        Ok(())
    }
}

impl DefraQueryHandler {
    pub(in crate::handler) async fn translate_filtered_join(
        &self,
        select: &Select,
        query: &Query,
        predicate: &Expr,
    ) -> PgWireResult<SqlStatement> {
        let syntax = |e: crate::error::PgCompatError| pg_error("42601", e.to_string());
        let selection = join::join_selection(select, query).map_err(syntax)?;
        let sources = self.join_sources(&selection).await?;
        let types = hints(&sources, predicate)?;
        join::translate_join(
            selection,
            Some(predicate),
            query,
            types.first(),
            &types[1..],
        )
        .map_err(syntax)
    }
}
