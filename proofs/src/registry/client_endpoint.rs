use super::{Axis::*, Property, Tier::*};

/// The command-line endpoint boundary.
pub(super) const CRATES: &str = "cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Client endpoint",
        name: "Unsupported schemes and missing hosts never reach authentication",
        axis: Tla,
        anchor: "crates/entry-points/cli/src/commands/client/http_client/mod.rs validate_endpoint; crates/entry-points/cli/src/commands/client/mod.rs ClientArgs::execute, get_url, has_url_scheme",
        model_ref: "MC_ClientEndpoint_{Green,Red_Scheme,Red_Host,Red_Suffix,Red_Rewrite,Red_Transport,Red_Credentials}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/node/client_url.rs unsupported_schemes_are_refused_before_authentication",
    },
    Property {
        family: "Client endpoint",
        name: "Only HTTP and HTTPS with a host are accepted",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/commands/client/http_client/mod.rs validate_endpoint",
        model_ref: "ClientEndpoint.lean",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/node/client_url.rs",
    },
];
