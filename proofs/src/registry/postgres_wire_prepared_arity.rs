use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres wire prepared arity",
        name: "INV_CheckedConversion / INV_ResolvedArity / INV_DescribeArity / INV_ExactBind / INV_Substitution: Parse, Describe, Bind and Execute agree on which slots exist",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/params.rs parameter_spans, parameter_number, count_params, substitute_params; crates/database/pg-compat/src/handler/protocol.rs PreparedSql::arity, DefraQueryParser::parse_sql, DefraQueryParser::get_parameter_types, DefraQueryHandler::do_describe_statement, DefraQueryHandler::on_bind, DefraQueryHandler::do_query",
        model_ref: "MC_PgWirePreparedArity_{Green,Red_UncheckedConversion,Red_DeclaredDropped,Red_DescribeHighest,Red_AtLeast,Red_AtMost,Red_RawSubstitution}.cfg",
        // The crate tests exercise the lexer and wire responses. The model
        // takes classified occurrences and decoded counts as boundaries.
        tiers: &[Boundary],
        bound_by: "crates/database/pg-compat/src/bridge/tests.rs count_params_basic, count_params_checks_wire_range, count_params_follows_the_lexer, substitute_only_scanned_parameters; crates/database/pg-compat/tests/wire.rs parse_rejects_oversized_parameter_before_describe, describe_uses_declared_and_inferred_arity, bind_requires_exact_prepared_arity; tools/integration-test/tests/testo/pg_compat/prepared.rs describe_and_bind_use_the_same_parameter_count, execute_preserves_literal_parameter_text",
    },
    Property {
        family: "Postgres wire prepared arity",
        name: "PgWirePreparedArity.resolvedCount_roundTrips_iff: the maximum round-trips through UInt16 exactly when both counts fit",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/params.rs parameter_number, count_params; crates/database/pg-compat/src/handler/protocol.rs DefraQueryParser::parse_sql",
        model_ref: "PgWirePreparedArity.lean",
        tiers: &[Boundary],
        bound_by: "crates/database/pg-compat/src/bridge/tests.rs count_params_checks_wire_range; crates/database/pg-compat/tests/wire.rs describe_uses_declared_and_inferred_arity",
    },
    Property {
        family: "Postgres wire prepared arity",
        name: "PgWirePreparedArity.replaces_iff_parameter: exact Bind supplies every real placeholder and leaves lookalikes untouched",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/params.rs parameter_spans, parameter_number, count_params, substitute_params; crates/database/pg-compat/src/handler/protocol.rs DefraQueryParser::parse_sql, DefraQueryHandler::on_bind, DefraQueryHandler::do_query",
        model_ref: "PgWirePreparedArity.lean",
        tiers: &[Boundary],
        bound_by: "crates/database/pg-compat/src/bridge/tests.rs substitute_only_scanned_parameters; tools/integration-test/tests/testo/pg_compat/prepared.rs execute_preserves_literal_parameter_text",
    },
];
