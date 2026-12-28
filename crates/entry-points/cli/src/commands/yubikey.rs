use super::identity::IdentityNewArgs;
use crate::config::Config;
use crate::error::{Error, Result};

pub(super) fn open() -> Result<Box<dyn keyring::Keyring>> {
    #[cfg(all(
        feature = "yubikey",
        any(target_os = "macos", target_os = "linux", target_os = "windows")
    ))]
    {
        let serial = std::env::var("DEFRA_YUBIKEY_SERIAL")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|serial| *serial != 0)
            .ok_or_else(|| {
                Error::Keyring(
                    "set DEFRA_YUBIKEY_SERIAL to the device's decimal serial number".into(),
                )
            })?;
        Ok(Box::new(keyring::YubiKeyKeyring::new(serial)))
    }
    #[cfg(not(all(
        feature = "yubikey",
        any(target_os = "macos", target_os = "linux", target_os = "windows")
    )))]
    {
        Err(unavailable())
    }
}

pub(super) fn generate(config: &Config, args: &IdentityNewArgs) -> Result<()> {
    let keyring = super::open_keyring(config)?;
    println!("{}", provision(keyring.as_ref(), args)?);
    Ok(())
}

/// Generate `args`' slot key and return the exported identity as
/// [`export_line`] renders it.
///
/// Split from [`generate`] so a caller holding its own keyring — a test with a
/// simulated PIV slot, which needs no card — runs the same checks and prints
/// the same line.
#[doc(hidden)]
pub fn provision(keyring: &dyn keyring::Keyring, args: &IdentityNewArgs) -> Result<String> {
    let name = args.name.as_deref().ok_or_else(|| {
        Error::Keyring("YubiKey identity generation requires --name 9a or --name 9c".into())
    })?;
    if args.output_key {
        return Err(Error::Keyring(
            keyring::Error::YubiKeyPrivateOperation.to_string(),
        ));
    }
    if args.key_type.as_deref().is_some_and(|key_type| {
        !matches!(
            key_type.to_ascii_lowercase().as_str(),
            "secp256r1" | "p256" | "p-256"
        )
    }) {
        return Err(Error::Keyring(
            "YubiKey identities require --type secp256r1".into(),
        ));
    }
    keyring
        .set(name, &[])
        .map_err(|error| Error::Keyring(error.to_string()))?;
    export_line(keyring, name, &args.output)
}

pub(super) fn export(keyring: Box<dyn keyring::Keyring>, name: &str, output: &str) -> Result<()> {
    println!("{}", export_line(keyring.as_ref(), name, output)?);
    Ok(())
}

/// The exported identity of `name`, as `identity export` prints it: `json`
/// gives an object, anything else two lines.
#[doc(hidden)]
pub fn export_line(keyring: &dyn keyring::Keyring, name: &str, output: &str) -> Result<String> {
    let key = public_key(keyring, name)?;
    let did = key.did()?;
    let public_key = key.to_hex_string();
    if output.eq_ignore_ascii_case("json") {
        return Ok(serde_json::to_string_pretty(&serde_json::json!({
            "did": did,
            "name": name,
            "publicKey": public_key,
        }))?);
    }
    Ok(format!("DID: {did}\nPublic key: {public_key}"))
}

fn public_key(
    keyring: &dyn keyring::Keyring,
    name: &str,
) -> Result<Box<dyn crypto::keys::PublicKey>> {
    let public_key = keyring
        .public_key(name)
        .map_err(|error| Error::Keyring(error.to_string()))?;
    Ok(crypto::public_key_from_bytes(
        crypto::KeyType::Secp256r1,
        &public_key,
    )?)
}

pub(super) fn owner_did(config: &Config, name: &str) -> Result<identity::Did> {
    let keyring = super::open_keyring(config)?;
    owner_did_with_keyring(keyring.as_ref(), name)
}

fn owner_did_with_keyring(keyring: &dyn keyring::Keyring, name: &str) -> Result<identity::Did> {
    Ok(identity::Did::new(public_key(keyring, name)?.did()?)?)
}

pub(super) fn auth_token(
    keyring: Box<dyn keyring::Keyring>,
    name: &str,
    url: &str,
    account: Option<&str>,
    lifetime: std::time::Duration,
) -> Result<String> {
    #[cfg(feature = "yubikey")]
    {
        let handle = keyring::KeyHandle::new(keyring.into(), name, keyring::KeyType::Secp256r1)
            .map_err(|error| Error::Keyring(error.to_string()))?;
        let identity = identity::KeyringIdentity::new(handle)?;
        super::client::generate_auth_token_from_identity_with_lifetime(
            &identity, url, account, lifetime,
        )
    }
    #[cfg(not(feature = "yubikey"))]
    {
        let _ = (keyring, name, url, account, lifetime);
        Err(unavailable())
    }
}

#[cfg(not(all(
    feature = "yubikey",
    any(target_os = "macos", target_os = "linux", target_os = "windows")
)))]
fn unavailable() -> Error {
    Error::Keyring(
        "YubiKey requires a CLI built with the yubikey feature on Linux, macOS, or Windows".into(),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use crypto::keys::{
        secp256r1::{Secp256r1PrivateKey, Secp256r1PublicKey},
        PrivateKey,
    };
    use zeroize::Zeroizing;

    use super::*;

    struct FakePivSlot {
        public_key: Vec<u8>,
        generated: AtomicBool,
    }

    impl FakePivSlot {
        fn new() -> Self {
            let private_key = Secp256r1PrivateKey::from_bytes(&[42; 32]).expect("test P-256 key");
            let public_key = private_key.public_key();
            let public_key = Secp256r1PublicKey::from_bytes(public_key.raw())
                .expect("P-256 public key")
                .underlying()
                .to_sec1_point(false)
                .as_bytes()
                .to_vec();
            Self {
                public_key,
                generated: AtomicBool::new(false),
            }
        }
    }

    impl keyring::Keyring for FakePivSlot {
        fn set(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
            assert_eq!(name, "9c");
            assert!(key.is_empty(), "PIV generation takes no private bytes");
            self.generated.store(true, Ordering::Relaxed);
            Ok(())
        }

        fn get(&self, _name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
            Err(keyring::Error::YubiKeyPrivateOperation)
        }

        fn get_private_key(&self, _name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
            Err(keyring::Error::YubiKeyPrivateOperation)
        }

        fn public_key(&self, name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
            assert_eq!(name, "9c");
            Ok(Zeroizing::new(self.public_key.clone()))
        }

        fn sign(&self, name: &str, message: &[u8]) -> keyring::Result<Vec<u8>> {
            assert_eq!(name, "9c");
            Secp256r1PrivateKey::from_bytes(&[42; 32])
                .unwrap()
                .sign(message)
                .map_err(|error| keyring::Error::YubiKey(error.to_string()))
        }

        fn delete(&self, _name: &str) -> keyring::Result<()> {
            unreachable!("generation and export do not delete")
        }

        fn list(&self) -> keyring::Result<Vec<String>> {
            Ok(vec!["9c".into()])
        }
    }

    #[cfg(feature = "yubikey")]
    #[test]
    #[mantra_macros::req_test("defra.identity.yubikey.bearer")]
    fn a_card_token_binds_the_slot_and_audience_without_exporting_the_key() {
        use crate::commands::identity::IdentityTokenArgs;
        use crate::config::KeyringBackend;

        let slot = FakePivSlot::new();
        let owner = owner_did_with_keyring(&slot, "9c").unwrap();
        let now = || std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
        let before = now();
        let args = IdentityTokenArgs {
            audience: "localhost:5432".into(),
            name: Some("9c".into()),
            identity: None,
            token_lifetime: std::time::Duration::from_secs(90),
        };
        let token = args
            .token(|| Ok(Box::new(FakePivSlot::new())), KeyringBackend::YubiKey)
            .unwrap();
        let verified = identity::auth::verify_bearer(&token, &["localhost:5432"]).unwrap();
        assert_eq!(verified.did, owner);
        assert!((before + 90..=now() + 90).contains(&verified.expires_at));
        assert!(identity::auth::verify_bearer(&token, &["other:5432"]).is_err());
        // The card branch signs on the PIV slot; a private-key backend would ask
        // it to reveal a key it cannot export and fail.
        assert!(args
            .token(|| Ok(Box::new(slot)), KeyringBackend::File)
            .is_err());
    }

    fn args(output_key: bool) -> IdentityNewArgs {
        IdentityNewArgs {
            key_type: Some("p256".into()),
            name: Some("9c".into()),
            output_key,
            output: "json".into(),
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.identity.yubikey.provision")]
    #[mantra_macros::req_test("defra.identity.yubikey.export")]
    fn generates_and_exports_the_slot_identity() {
        let slot = FakePivSlot::new();
        let printed = provision(&slot, &args(false)).unwrap();
        assert!(slot.generated.load(Ordering::Relaxed));

        let exported = public_key(&slot, "9c").unwrap();
        let did = exported.did().unwrap();
        // `identity new` prints the JSON export of the key it just generated.
        let printed: serde_json::Value = serde_json::from_str(&printed).unwrap();
        assert_eq!(printed["did"], serde_json::json!(did));
        assert_eq!(printed["name"], serde_json::json!("9c"));
        assert_eq!(
            printed["publicKey"],
            serde_json::json!(exported.to_hex_string())
        );

        let owner = owner_did_with_keyring(&slot, "9c").unwrap();
        assert_eq!(owner.as_str(), did);
    }

    #[test]
    fn the_export_says_the_did_and_the_public_key_in_both_formats() {
        let slot = FakePivSlot::new();
        let exported = public_key(&slot, "9c").unwrap();
        assert_eq!(
            export_line(&slot, "9c", "text").unwrap(),
            format!(
                "DID: {}\nPublic key: {}",
                exported.did().unwrap(),
                exported.to_hex_string()
            )
        );
        let json: serde_json::Value =
            serde_json::from_str(&export_line(&slot, "9c", "JSON").unwrap()).unwrap();
        assert_eq!(json["did"], serde_json::json!(exported.did().unwrap()));
        assert_eq!(json["name"], serde_json::json!("9c"));
    }

    #[test]
    fn generation_refuses_a_name_it_cannot_address_and_a_wrong_type() {
        // Neither refusal may reach the card: a wrong slot or key type is a
        // usage error, and generating into one anyway would be worse.
        let slot = FakePivSlot::new();
        let mut unnamed = args(false);
        unnamed.name = None;
        assert_eq!(
            provision(&slot, &unnamed).unwrap_err().to_string(),
            "keyring error: YubiKey identity generation requires --name 9a or --name 9c"
        );
        let mut wrong_type = args(false);
        wrong_type.key_type = Some("ed25519".into());
        assert_eq!(
            provision(&slot, &wrong_type).unwrap_err().to_string(),
            "keyring error: YubiKey identities require --type secp256r1"
        );
        assert!(!slot.generated.load(Ordering::Relaxed));
    }

    #[test]
    #[mantra_macros::req_test("defra.identity.yubikey.private")]
    fn refuses_private_key_output_before_generating() {
        let slot = FakePivSlot::new();
        let error = provision(&slot, &args(true)).unwrap_err();

        assert_eq!(
            error.to_string(),
            "keyring error: YubiKey identities do not support private key import, export, or deletion"
        );
        assert!(!slot.generated.load(Ordering::Relaxed));
    }
}
