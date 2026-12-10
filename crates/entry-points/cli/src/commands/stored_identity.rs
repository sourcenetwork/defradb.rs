//! An identity's private key as the keyring keeps it: its key type, `:`,
//! then the key's bytes, the form Go keeps its node identity in. The type is
//! kept because the bytes cannot say it: a secp256k1 key and a P-256 key are
//! both 32 bytes. A key kept bare, as identities were before, is read by its
//! length: 32 bytes is secp256k1, 64 bytes (seed and public key) Ed25519.
//! The type is read first, so a typed key whose bytes are cut short is
//! refused as a short key of its type, never taken for a bare one.

use identity::{FullIdentity, IdentityKeyType, RawIdentity};
use zeroize::Zeroizing;

use crate::error::{Error, Result};

/// `identity`'s private key, typed, as the keyring keeps it.
pub(crate) fn encode(identity: &RawIdentity) -> Zeroizing<Vec<u8>> {
    let mut encoded = Zeroizing::new(format!("{}:", identity.identity_key_type()).into_bytes());
    encoded.extend_from_slice(identity.priv_key().raw());
    encoded
}

/// The key type and private key bytes `stored` holds for the identity
/// `name`, typed or bare: a known key type and `:` first is a typed key,
/// whatever its length; otherwise a bare key is read by its length. The
/// error never shows the bytes.
pub(crate) fn decode<'a>(name: &str, stored: &'a [u8]) -> Result<(IdentityKeyType, &'a [u8])> {
    let separator = stored.iter().position(|byte| *byte == b':');
    let typed = separator.and_then(|separator| {
        let key_type = std::str::from_utf8(&stored[..separator]).ok()?;
        let key_type = key_type.parse::<IdentityKeyType>().ok()?;
        Some((key_type, &stored[separator + 1..]))
    });
    if let Some(typed) = typed {
        return Ok(typed);
    }
    match (stored.len(), separator) {
        (32, _) => Ok((IdentityKeyType::Secp256k1, stored)),
        (64, _) => Ok((IdentityKeyType::Ed25519, stored)),
        (_, Some(_)) => Err(Error::InvalidIdentity(format!(
            "unknown key type for '{name}'"
        ))),
        (length, None) => Err(Error::InvalidIdentity(format!(
            "invalid key length for '{name}': {length} bytes (expected 32 for secp256k1, 64 for \
             ed25519, or a key type and ':' before the key)"
        ))),
    }
}

/// The key an `--identity` flag gives, as the keyring keeps it: `<type>:<hex>`
/// names a key of any type (`secp256r1:…`); otherwise the flag is hex, `0x`
/// allowed, of a bare key, read by its length, or of a typed key as
/// `defradb keyring get` prints it. The error never shows the key.
pub(crate) fn from_hex(flag: &str) -> Result<Vec<u8>> {
    let invalid_hex =
        |e: hex::FromHexError| Error::InvalidIdentity(format!("invalid hex in identity key: {e}"));
    let Some((key_type, key_hex)) = flag.split_once(':') else {
        return hex::decode(flag.strip_prefix("0x").unwrap_or(flag)).map_err(invalid_hex);
    };
    // Never echo what was given: a key with a trailing `:` puts the whole
    // key where the type goes, and an error is printed to stderr.
    let key_type: IdentityKeyType = key_type
        .parse()
        .map_err(|_| Error::InvalidIdentity("unknown key type".to_string()))?;
    let key = Zeroizing::new(hex::decode(key_hex).map_err(invalid_hex)?);
    let mut typed = format!("{key_type}:").into_bytes();
    typed.extend_from_slice(&key);
    Ok(typed)
}

#[cfg(test)]
mod tests {
    use identity::Identity as _;

    use super::*;
    use crate::commands::client::raw_identity_from_key_bytes as read_key;

    fn secp256k1() -> RawIdentity {
        RawIdentity::from_secp256k1(crypto::generate_secp256k1().unwrap()).unwrap()
    }

    fn ed25519() -> RawIdentity {
        RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap()
    }

    fn secp256r1() -> RawIdentity {
        RawIdentity::from_secp256r1(crypto::generate_secp256r1().unwrap()).unwrap()
    }

    /// A key the keyring kept bare, as identities were before keys were
    /// typed, still reads as the same identity: the same DID, so it signs
    /// as the same caller.
    #[test]
    fn a_bare_key_kept_before_types_reads_as_the_same_identity() {
        for original in [secp256k1(), ed25519()] {
            let key_type = original.identity_key_type();
            let bare = original.priv_key().raw().to_vec();
            let read = read_key("old", &bare).unwrap();
            assert_eq!(read.did().unwrap(), original.did().unwrap(), "{key_type}");
            assert_eq!(read.identity_key_type(), key_type);
        }
    }

    /// A typed key reads back as its own type, P-256 included, which a bare
    /// 32-byte key would be read as secp256k1.
    #[test]
    fn a_typed_key_reads_back_as_its_own_identity() {
        for original in [secp256k1(), secp256r1(), ed25519()] {
            let key_type = original.identity_key_type();
            let read = read_key("new", &encode(&original)).unwrap();
            assert_eq!(read.did().unwrap(), original.did().unwrap(), "{key_type}");
        }
    }

    /// An `--identity` flag names the identity whatever its type: typed as
    /// `<type>:<hex>`, as `keyring get` prints a typed key, or bare, read by
    /// its length. A P-256 key is not taken for a secp256k1 one.
    #[test]
    fn an_identity_flag_reads_as_the_identity_it_names() {
        for original in [secp256k1(), secp256r1(), ed25519()] {
            let key_type = original.identity_key_type();
            let key_hex = hex::encode(original.priv_key().raw());
            let mut flags = vec![
                format!("{key_type}:{key_hex}"),
                hex::encode(&*encode(&original)),
            ];
            if key_type != IdentityKeyType::Secp256r1 {
                flags.extend([key_hex.clone(), format!("0x{key_hex}")]);
            }
            for flag in flags {
                let read = read_key("--identity", &from_hex(&flag).unwrap()).unwrap();
                assert_eq!(read.did().unwrap(), original.did().unwrap(), "{flag}");
            }
        }
        assert!(from_hex("p384:00").is_err());
    }

    /// A P-256 key cut short so that, typed, it is 32 bytes long is a short
    /// P-256 key and refused, never a bare secp256k1 key signing as someone
    /// else, whether the keyring holds it or an `--identity` flag gives it.
    #[test]
    fn a_truncated_typed_key_is_refused_not_read_as_a_bare_one() {
        let key = secp256r1().priv_key().raw()[..22].to_vec();
        let mut stored = b"secp256r1:".to_vec();
        stored.extend_from_slice(&key);
        assert_eq!(stored.len(), 32);
        assert_eq!(
            decode("cut", &stored).unwrap(),
            (IdentityKeyType::Secp256r1, key.as_slice())
        );
        assert!(read_key("cut", &stored).is_err());
        let flag = from_hex(&format!("secp256r1:{}", hex::encode(&key))).unwrap();
        assert!(read_key("--identity", &flag).is_err());
    }
}
