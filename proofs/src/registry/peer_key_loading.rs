use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-node, defra-pinc, ffi";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A peer key the caller hands in for one start (Go's P2PPrivateKey)
        // is used as given: never checked against the store and never
        // recorded in it, so a later start without it carries on with the
        // store's own key.
        family: "Peer key loading",
        name: "INV_StartKeyStarts / INV_StartKeyLeavesNoMark / INV_PlainKeyStable / INV_KeyringIdentityStable: a start with a start key always starts, leaves no mark that refuses a later plain start, and never changes the key plain starts use; a keyring that lost or changed either half never starts another identity",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/peer_key.rs load_with_keyring, load_or_create; crates/entry-points/defra-node/src/start_peer_key.rs StartPeerKey; crates/entry-points/defra-node/src/pinc_runtime.rs setup_pinc; crates/entry-points/ffi/src/node/mod.rs build_node_state",
        model_ref: "MC_PeerKeyLoad_{Green,Red_StartKeyChecked,Red_StartKeyRecorded,Red_RecordEdOnly}.cfg",
        tiers: &[Contract],
        bound_by: "crates/entry-points/defra-node/tests/unit/peer_keyring.rs a_start_key_is_used_as_given_and_leaves_a_plain_store_as_it_was, a_start_key_starts_a_keyring_store_without_changing_it, a_recorded_identity_refuses_a_missing_or_replaced_ml_dsa_seed, a_recorded_ed25519_identity_is_upgraded_once",
    },
    Property {
        family: "Peer key loading",
        name: "start_key_is_used / start_key_leaves_store / plain_after_start_key / lost_seed_is_refused / keyring_restart_keeps_the_pair: a start key is answered as given, the store comes back unchanged, and a plain start after it loads what it would have without it; a keyring start after another uses the same pair or is refused",
        axis: Lean,
        anchor: "crates/entry-points/defra-node/src/peer_key.rs load_with_keyring, load_or_create",
        model_ref: "PeerKeyLoad (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Two starts that both find a missing or legacy key file must not
        // each finish it with a seed of their own.
        family: "Peer key loading",
        name: "INV_RunsWithTheStoredPair: starts racing to create or upgrade one peer key file all run with the pair it ends up holding",
        axis: Tla,
        anchor: "crates/database/pinc/src/seed.rs load_or_generate_file, read_key_file, lock_beside, write_key_file",
        model_ref: "MC_PeerKeyFileUpgrade_{Green,Red_NoLock,Red_NoSecondRead}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/seed.rs racing_starts_all_return_the_pair_the_file_keeps",
    },
];
