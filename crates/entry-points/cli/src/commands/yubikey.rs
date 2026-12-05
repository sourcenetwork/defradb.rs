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
    export(keyring, name, &args.output)
}

pub(super) fn export(keyring: Box<dyn keyring::Keyring>, name: &str, output: &str) -> Result<()> {
    let key = public_key(keyring.as_ref(), name)?;
    let did = key.did()?;
    let public_key = key.to_hex_string();
    if output.eq_ignore_ascii_case("json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "did": did,
                "name": name,
                "publicKey": public_key,
            }))?
        );
    } else {
        println!("DID: {did}\nPublic key: {public_key}");
    }
    Ok(())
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
    Ok(identity::Did::new(
        public_key(keyring.as_ref(), name)?.did()?,
    )?)
}

pub(super) fn auth_token(
    config: &Config,
    name: &str,
    url: &str,
    account: Option<&str>,
) -> Result<String> {
    #[cfg(feature = "yubikey")]
    {
        let keyring = super::open_keyring(config)?;
        let handle = keyring::KeyHandle::new(keyring.into(), name, keyring::KeyType::Secp256r1)
            .map_err(|error| Error::Keyring(error.to_string()))?;
        let identity = identity::KeyringIdentity::new(handle)?;
        super::client::generate_auth_token_from_identity(&identity, url, account)
    }
    #[cfg(not(feature = "yubikey"))]
    {
        let _ = (config, name, url, account);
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
