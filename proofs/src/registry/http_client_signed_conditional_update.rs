use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HTTP client-signed conditional update",
        name: "accepted_filter_has_approved_target",
        axis: Lean,
        anchor: "crates/database/db/src/stream/signing/update.rs single_document_target",
        model_ref: "ClientSignedUpdateFilter (lake build); single_document_filter_admission_matches_model",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/stream/signing_update.rs single_document_filter_admission_matches_model",
    },
];
