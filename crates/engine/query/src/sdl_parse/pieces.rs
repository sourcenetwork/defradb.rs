//! `@pieces`: how a `Blob` field's content is cut into pieces.
//!
//! For `data: Blob @pieces(min: 32, avg: 64, max: 128)` on `Document`, the
//! sizes are KiB everywhere: in the SDL, in the definition and in the listing,
//! so the cutter reads one unit. A `Blob` without the directive takes the
//! defaults, written into the definition so a later change of them leaves it
//! alone.

use graphql_parser::schema::Directive;
use schema::{PieceSettings, DEFAULT_PIECE_AVG_KIB, DEFAULT_PIECE_MAX_KIB, DEFAULT_PIECE_MIN_KIB};

use crate::error::{QueryError, Result};

use super::directives::{directive_u32_naming_value, get_directive_arg, known_directive_arguments};

/// The defaults a `Blob` without a `@pieces` directive is given, in KiB.
pub(super) fn default_piece_settings() -> PieceSettings {
    PieceSettings::fastcdc()
}

/// Reads `@pieces` on the field `owner`, written `Type.field` for errors.
pub(super) fn parse_pieces_directive(
    directive: &Directive<'_, String>,
    owner: &str,
) -> Result<PieceSettings> {
    let known = known_directive_arguments("pieces");
    for (i, (name, _)) in directive.arguments.iter().enumerate() {
        if !known.contains(&name.as_str()) {
            return Err(QueryError::parse(format!(
                "@pieces has no argument {name}. It takes {}. Field: {owner}",
                known.join(" and ")
            )));
        }
        if directive.arguments[..i]
            .iter()
            .any(|(seen, _)| seen == name)
        {
            return Err(QueryError::parse(format!(
                "@pieces has {name} twice. Field: {owner}"
            )));
        }
    }
    let read = |name: &str, default_kib: u32| -> Result<u32> {
        get_directive_arg(directive, name)
            .map(|value| {
                directive_u32_naming_value(name, value)
                    .map_err(|e| QueryError::parse(format!("@pieces {e}. Field: {owner}")))
            })
            .unwrap_or(Ok(default_kib))
    };
    let min_kib = read("min", DEFAULT_PIECE_MIN_KIB)?;
    let avg_kib = read("avg", DEFAULT_PIECE_AVG_KIB)?;
    let max_kib = read("max", DEFAULT_PIECE_MAX_KIB)?;
    let settings = PieceSettings::fastcdc().with_sizes_kib(min_kib, avg_kib, max_kib);
    schema::ensure_piece_settings(owner, &settings)
        .map_err(|error| QueryError::parse(error.to_string()))?;
    Ok(settings)
}
