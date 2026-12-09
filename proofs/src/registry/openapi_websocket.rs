use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "defra-http";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "OpenAPI WebSocket responses",
        name: "WebSocketResponses",
        axis: Tla,
        anchor: "crates/surfaces/http/src/openapi.rs operation, responses_for",
        model_ref: "MC_OpenApiWebSocket_{Green,Red_Success}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "OpenAPI WebSocket responses",
        name: "published_advertises_no_success / published_advertises_the_refusal / published_keeps_every_other_key",
        axis: Lean,
        anchor: "crates/surfaces/http/src/openapi.rs operation, responses_for",
        model_ref: "OpenApiWebSocket (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
