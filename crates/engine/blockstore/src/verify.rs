//! CID verification for P2P-received blocks.
//!
//! Replication accepts SHA2-256 and the BLAKE2s document history profile.
//! Callers expecting a specific profile must select it explicitly.

use cid::Cid;
use multihash_codetable::Code;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// Verify that `data` hashes to the digest encoded in `cid`.
///
/// Rejects CIDs that use any hash algorithm other than SHA2-256 to prevent
/// an unsupported-algorithm bypass. Returns an error if:
/// - The CID uses an algorithm other than SHA2-256, or
/// - The SHA2-256 digest of `data` does not match the digest in `cid`.
pub fn verify_block_cid(cid: &Cid, data: &[u8]) -> Result<()> {
    let mh = cid.hash();
    let code = mh.code();

    if code != u64::from(Code::Sha2_256) {
        return Err(Error::UnsupportedHashAlgorithm {
            code,
            cid: cid.to_string(),
        });
    }

    let mut hasher = Sha256::new();
    hasher.update(data);
    let computed = hasher.finalize();

    if mh.digest() != computed.as_slice() {
        return Err(Error::CidVerificationFailed {
            cid: cid.to_string(),
        });
    }

    Ok(())
}

/// Verify a DAG-CBOR CID using the caller's trusted hash profile.
/// The algorithm advertised by the untrusted CID does not select the profile.
pub fn verify_dag_block_cid(
    cid: &Cid,
    data: &[u8],
    profile: defra_core::BlockCidProfile,
) -> Result<()> {
    if cid.hash().code() != profile.multihash_code() {
        return Err(Error::UnsupportedHashAlgorithm {
            code: cid.hash().code(),
            cid: cid.to_string(),
        });
    }
    let expected = profile
        .cid(data)
        .map_err(|_| Error::CidVerificationFailed {
            cid: cid.to_string(),
        })?;
    if *cid != expected {
        return Err(Error::CidVerificationFailed {
            cid: cid.to_string(),
        });
    }
    Ok(())
}

/// Verify a replicated block using the supported wire hash algorithms.
/// BLAKE2s is reserved for unsigned, unencrypted document history. The
/// database separately checks the profile committed by the collection.
pub fn verify_replication_block_cid(cid: &Cid, data: &[u8]) -> Result<()> {
    use defra_core::{Block, BlockCidProfile, CrdtDelta};

    let proof = BlockCidProfile::Blake2s256;
    if cid.hash().code() != proof.multihash_code() {
        return verify_block_cid(cid, data);
    }
    verify_dag_block_cid(cid, data, proof)?;
    let invalid = || Error::CidVerificationFailed {
        cid: cid.to_string(),
    };
    let block = Block::from_dag_cbor(data).map_err(|_| invalid())?;
    if block.signature.is_some()
        || block.encryption.is_some()
        || block.no_owner
        || !matches!(&block.delta, CrdtDelta::Lww(_) | CrdtDelta::Composite(_))
        || matches!(&block.delta, CrdtDelta::Lww(_))
            && block.links.as_ref().is_some_and(|links| !links.is_empty())
        || block.all_links().iter().any(|link| {
            link.codec() != defra_core::DAG_CBOR_CODEC
                || link.hash().code() != proof.multihash_code()
                || link.hash().size() != 32
        })
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use multihash::Multihash;
    use multihash_codetable::{Code, MultihashDigest};

    #[test]
    fn replica_blake2s_cids_require_unsigned_document_blocks_with_proof_links() {
        use defra_core::{Block, BlockCidProfile, CrdtDelta, LwwDeltaPayload};

        let profile = BlockCidProfile::Blake2s256;
        let mut block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "title".into(),
                collection_version_id: "version".into(),
                priority: 1,
                data: b"\x61a".to_vec(),
            }),
            vec![],
            vec![],
        );
        let raw = block.to_dag_cbor().unwrap();
        let cid = profile.cid(&raw).unwrap();
        assert!(verify_replication_block_cid(&cid, &raw).is_ok());
        assert!(verify_replication_block_cid(&cid, b"wrong bytes").is_err());
        assert!(verify_block_cid(&cid, &raw).is_err());
        for unsupported in [b"generic payload".as_slice(), b""] {
            assert!(
                verify_replication_block_cid(&profile.cid(unsupported).unwrap(), unsupported)
                    .is_err()
            );
        }

        block.heads = Some(vec![BlockCidProfile::Sha2_256.cid(&raw).unwrap()]);
        let mixed = block.to_dag_cbor().unwrap();
        assert!(verify_replication_block_cid(&profile.cid(&mixed).unwrap(), &mixed).is_err());
        block.heads = None;
        block.signature = Some(cid);
        let signed = block.to_dag_cbor().unwrap();
        assert!(verify_replication_block_cid(&profile.cid(&signed).unwrap(), &signed).is_err());
    }

    fn sha256_cid(data: &[u8]) -> Cid {
        let hash = Code::Sha2_256.digest(data);
        Cid::new_v1(0x71, hash)
    }

    #[test]
    fn valid_block_passes() {
        let data = b"hello world";
        let cid = sha256_cid(data);
        assert!(verify_block_cid(&cid, data).is_ok());
    }

    #[test]
    fn tampered_data_fails() {
        let data = b"hello world";
        let cid = sha256_cid(data);
        let tampered = b"evil world!!";
        let err = verify_block_cid(&cid, tampered).unwrap_err();
        assert!(
            matches!(err, Error::CidVerificationFailed { cid: ref got } if *got == cid.to_string()),
            "got {err:?}"
        );
    }

    #[test]
    fn blake2s_requires_an_explicit_profile_and_exact_dag_cbor_cid() {
        use defra_core::BlockCidProfile::{Blake2s256, Sha2_256};

        let data = b"abc";
        let cid = Blake2s256.cid(data).unwrap();
        assert_eq!(
            cid.to_string(),
            "bafy6bzacebiiyxumgj6bjyxbu4v2gtxliuxtormlecpnmorjjwmzwtegm5mye",
        );
        assert!(verify_dag_block_cid(&cid, data, Blake2s256).is_ok());
        assert!(verify_dag_block_cid(&cid, b"abd", Blake2s256).is_err());
        assert!(verify_dag_block_cid(&cid, data, Sha2_256).is_err());
        assert!(verify_block_cid(&cid, data).is_err());
        let raw = Cid::new_v1(0x55, *cid.hash());
        assert!(verify_dag_block_cid(&raw, data, Blake2s256).is_err());
    }

    #[test]
    fn unsupported_algorithm_fails() {
        // Construct a CID with Blake2b-256 (multihash code 0xb220)
        let digest = [0u8; 32];
        let mh: Multihash<64> = Multihash::wrap(0xb220, &digest).unwrap();
        let cid = Cid::new_v1(0x71, mh);
        let err = verify_block_cid(&cid, b"anything").unwrap_err();
        assert!(matches!(
            err,
            Error::UnsupportedHashAlgorithm { code: 0xb220, .. }
        ));
    }
}
