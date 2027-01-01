use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, defra-http";

const ANCHOR: &str = "crates/engine/query/src/rest/operations.rs RestOperationsImpl::fetch_full_document; crates/surfaces/http/src/handlers/documents.rs get_document";
const TEST: &str = "tools/integration-test/tests/testo/node/document_get.rs a_document_get_returns_the_same_leaves_as_graphql";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "REST document leaves",
        name: "SameSelection — a document read requests one ID, scalars and scalar arrays without expanding relations",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_RestDocumentLeaves_Green.cfg / MC_RestDocumentLeaves_Red_*.cfg",
        tiers: &[Behavioral],
        bound_by: TEST,
    },
    Property {
        family: "REST document leaves",
        name: "sameSelection — filtering any schema preserves every leaf including all scalar array slots",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "RestDocumentLeaves.sameSelection",
        tiers: &[Contract],
        bound_by: TEST,
    },
];
