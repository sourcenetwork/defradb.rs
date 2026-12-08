//! A home whose genesis lists several devices' voter keys, with epochs short
//! enough for a test to cross one in seconds.
//!
//! Every device votes under an ML-DSA-65 key it generated in its own Vera
//! directory (`vera_node::device_voter_key`); only the public half goes into
//! the genesis record, so no key moves between devices. A device the genesis
//! lists may hold a term from epoch 0 on; one the account key adds later
//! enrolls its key and waits for the next epoch. Every device gets the record
//! in its Vera directory, as the creator's first start and a backup's would
//! write it.

use std::path::Path;

use commonware_codec::Encode as _;
use defra_node::vera_embedded::DeviceKey;
use vera_genesis::{HomeVoter, ValidatorConfig, VeraGenesis};

use super::switching::identity;

/// Blocks in each of the home's epochs.
pub(super) const BLOCKS_PER_EPOCH: u64 = 32;

/// The genesis record of a home with [`identity`]'s operators whose devices
/// are `devices`, each a transport key and the directory of the DefraDB node
/// that runs it, in order; the first created it.
pub(super) fn deal(devices: &[(&DeviceKey, &Path)]) -> Vec<u8> {
    let deployment = identity();
    let creator = devices[0].0.public_key();
    let (epoch_info, _) =
        vera_node::trusted_setup(deployment.chain_id, [creator.clone()]).expect("sharing");
    let genesis = VeraGenesis {
        chain_id: deployment.chain_id,
        operators: Some(
            serde_json::from_value(serde_json::json!({
                "threshold": deployment.threshold,
                "keys": deployment.operator_keys,
            }))
            .expect("operators"),
        ),
        timestamp: deployment.created,
        devices: devices
            .iter()
            .map(|(key, _)| hex::encode(key.public_key().encode()))
            .collect(),
        sealed_bulletin: deployment.sealed_bulletin,
        hybrid_command_keys: Vec::new(),
        validator_transport: None,
        home_voters: devices
            .iter()
            .map(|(key, directory)| HomeVoter {
                device: hex::encode(key.public_key().encode()),
                mldsa65_public_key: hex::encode(
                    vera_node::device_voter_key(&directory.join("vera"))
                        .expect("voter key")
                        .public_key(),
                ),
            })
            .collect(),
        validators: vec![ValidatorConfig {
            address: format!("{:?}", vera_node::validator_address(&creator)),
            consensus_pubkey: hex::encode(creator.encode()),
            p2p_address: "127.0.0.1:0".into(),
        }],
        policies: Vec::new(),
        placed_policies: Vec::new(),
        node_demerits: Vec::new(),
        epoch_info: Some(vera_node::epoch_info_hex(&epoch_info)),
        blocks_per_epoch: BLOCKS_PER_EPOCH,
        simplex: vera_domain::SimplexParameters {
            stall_timeout_ms: vera_node::SOLO_STALL_TIMEOUT_MS,
            ..Default::default()
        },
        timestamp_step_secs: Some(u64::MAX),
    };
    let record = serde_json::to_vec_pretty(&genesis).expect("record");
    for (_, directory) in devices {
        std::fs::write(directory.join("vera").join("solo-genesis.json"), &record).expect("record");
    }
    record
}
