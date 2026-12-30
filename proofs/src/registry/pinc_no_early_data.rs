use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "defra-pinc";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "pinc no early data",
    name: "INV_NoApplicationBeforeAnswer - no application data is written before a resumed pinc peer answers",
    axis: Tla,
    anchor: "crates/database/pinc/src/endpoint.rs Node::connection Node::connection_checked Node::connected",
    model_ref: "MC_PincNoEarlyData_{Green,Red_WriteBeforeAnswer}.cfg",
    tiers: &[Contract],
    bound_by: "crates/database/pinc/src/tests/redial.rs a_resumed_connection_does_not_write_application_data_before_the_peer_answers",
}];
