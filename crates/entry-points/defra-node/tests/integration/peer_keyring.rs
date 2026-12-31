use std::sync::Arc;

use crate::outcome;

use defra_node::NodeBuilder;
use keyring::Keyring;
use outcome::Result;

#[test]
#[cfg(feature = "p2p")]
fn pinc_uses_the_application_keyring_identity_after_restart() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            use crypto::Key;
            use defra_node::PincConfig;

            let dir = tempfile::tempdir()?;
            let keyring = Arc::new(keyring::FileKeyring::open(
                dir.path().join("keys"),
                b"test-password",
            )?);
            let key = crypto::generate_ed25519()?;
            keyring.set(keyring::PEER_KEY, key.raw())?;
            keyring.set(keyring::PEER_ML_DSA_KEY, &[9u8; 32])?;
            let seed: [u8; 32] = key.raw()[..32].try_into()?;
            let seeds = defra_pinc::PeerSeeds::from_arrays(seed, [9u8; 32]);
            let expected = defra_pinc::peer_id_from_seeds(&seeds)
                .map_err(|error| error.to_string())?
                .to_string();
            for _ in 0..2 {
                let node = NodeBuilder::default()
                    .data_path(dir.path().join("node"))
                    .with_peer_keyring(keyring.clone())
                    .with_pinc(PincConfig {
                        bind: std::net::SocketAddr::new(
                            std::net::IpAddr::from(std::net::Ipv4Addr::LOCALHOST),
                            0,
                        ),
                        secret_key_path: None,
                        allowlist: Default::default(),
                        peer_key: defra_node::PeerKeySource::Store,
                        ..Default::default()
                    })
                    .build()
                    .await?;
                let identity = node
                    .p2p_system()
                    .expect("pinc node")
                    .ops()
                    .local_peer_id()
                    .await?;
                assert_eq!(identity, expected);
                node.shutdown().await.unwrap();
            }
            Ok(())
        })
        .unwrap()
}
