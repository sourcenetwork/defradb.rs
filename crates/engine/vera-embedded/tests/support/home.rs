//! A home whose genesis lists several devices' voter keys, with epochs short
//! enough for a test to cross one in seconds.
//!
//! Every device votes under an ML-DSA-65 key it generated in its own
//! directory (`vera_node::device_voter_key`); only the public half goes into
//! the genesis record, so no key moves between devices. A device the genesis
//! lists may hold a term from epoch 0 on, without the account key enrolling
//! its key and an epoch passing first. Every device gets the record in its
//! directory, as the creator's first start and a backup's would write it.

use std::net::SocketAddr;
use std::path::Path;

use commonware_codec::Encode as _;
use vera_genesis::{HomeVoter, ValidatorConfig, VeraGenesis};
use vera_node::{EmbeddedConfig, SoloGenesis};

/// Blocks in each of the home's epochs.
#[allow(dead_code, reason = "not every test crosses an epoch")]
pub(crate) const BLOCKS_PER_EPOCH: u64 = 32;

/// The genesis record of a home with `identity`, whose `devices` are the
/// devices in `directories`, in order; the first created it.
pub(crate) fn home(identity: &SoloGenesis, directories: &[&Path]) -> Vec<u8> {
    assert_eq!(identity.devices.len(), directories.len());
    let creator = identity.devices[0].clone();
    let (epoch_info, _) = vera_node::trusted_setup(identity.chain_id, [creator.clone()]).unwrap();
    let genesis = VeraGenesis {
        chain_id: identity.chain_id,
        operators: Some(identity.operators.clone()),
        timestamp: identity.timestamp,
        devices: identity
            .devices
            .iter()
            .map(|key| hex::encode(key.encode()))
            .collect(),
        sealed_bulletin: identity.sealed_bulletin,
        hybrid_command_keys: Vec::new(),
        validator_transport: None,
        home_voters: identity
            .devices
            .iter()
            .zip(directories)
            .map(|(key, directory)| HomeVoter {
                device: hex::encode(key.encode()),
                mldsa65_public_key: hex::encode(
                    vera_node::device_voter_key(directory).unwrap().public_key(),
                ),
            })
            .collect(),
        validators: vec![ValidatorConfig {
            address: format!("{:?}", vera_node::validator_address(&creator)),
            consensus_pubkey: hex::encode(creator.encode()),
            p2p_address: "127.0.0.1:0".into(),
        }],
        policies: Vec::new(),
        placed_policies: identity.policies.clone(),
        node_demerits: Vec::new(),
        epoch_info: Some(vera_node::epoch_info_hex(&epoch_info)),
        blocks_per_epoch: BLOCKS_PER_EPOCH,
        simplex: vera_domain::SimplexParameters {
            stall_timeout_ms: vera_node::SOLO_STALL_TIMEOUT_MS,
            ..Default::default()
        },
        timestamp_step_secs: Some(u64::MAX),
    };
    let record = serde_json::to_vec_pretty(&genesis).unwrap();
    // Every device holds the record its first start as a backup would
    // write, so its settings can name the device it follows.
    for directory in directories {
        std::fs::write(directory.join("solo-genesis.json"), &record).unwrap();
    }
    record
}

/// The settings of the device in `directory` as the validator of the home
/// whose record is `record`, listening at `listen`.
#[allow(dead_code, reason = "a hosted test configures its device instead")]
pub(crate) fn validating(directory: &Path, record: &[u8], listen: SocketAddr) -> EmbeddedConfig {
    EmbeddedConfig::backup(directory, record.to_vec(), listen, listen)
        .unwrap()
        .validating()
}
