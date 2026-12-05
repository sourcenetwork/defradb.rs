use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "keyring, identity, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "YubiKey identity",
        name: "NoOverwrite and SameSigner",
        axis: Tla,
        anchor: "crates/foundation/keyring/src/yubikey.rs set; crates/building-blocks/identity/src/keyring_identity.rs sign_message",
        model_ref: "MC_YubiKeyIdentity_*.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "YubiKey identity",
        name: "publicOnly",
        axis: Lean,
        anchor: "crates/foundation/keyring/src/yubikey.rs get get_private_key",
        model_ref: "YubiKeyIdentity (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "YubiKey identity",
        name: "ownerIsNotCaller",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/commands/start/server.rs init_store_and_server",
        model_ref: "YubiKeyIdentity (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
