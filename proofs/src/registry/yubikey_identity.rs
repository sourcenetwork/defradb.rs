use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "keyring, identity, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "YubiKey identity",
        name: "NoOverwrite, SameSigner, NotBlocked, RefusedNeverSigns and BoundedWait",
        axis: Tla,
        anchor: "crates/foundation/keyring/src/yubikey.rs provision set sign DeviceLock; crates/building-blocks/identity/src/keyring_identity.rs sign_message",
        model_ref: "MC_YubiKeyIdentity_*.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "YubiKey identity",
        name: "publicOnly",
        axis: Lean,
        anchor: "crates/foundation/keyring/src/yubikey.rs get get_private_key public_key",
        model_ref: "YubiKeyIdentity (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "YubiKey identity",
        name: "lastRetryIsKept and aPermittedSignatureLeavesRetries",
        axis: Lean,
        anchor: "crates/foundation/keyring/src/yubikey.rs check_pin_retries",
        model_ref: "YubiKeyIdentity (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/keyring/src/yubikey.rs tests::a_signature_below_the_retry_floor_is_refused_without_sending_the_pin",
    },
    Property {
        family: "YubiKey identity",
        name: "ownerIsNotCaller",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/commands/start/server.rs init_store_and_server",
        model_ref: "YubiKeyIdentity (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/node/node_acp_owner.rs a_node_started_with_a_node_acp_owner_is_owned_by_that_did",
    },
];
