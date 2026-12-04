use sha2::{Digest, Sha256};
use yubikey::{
    piv::{self, AlgorithmId, ManagementSlotId, Origin, SlotAlgorithmId, SlotId},
    MgmKey, PinPolicy, Serial, TouchPolicy, YubiKey,
};
use zeroize::Zeroizing;

use crate::{Error, Keyring, Result};

const SLOTS: [(&str, SlotId); 2] = [("9a", SlotId::Authentication), ("9c", SlotId::Signature)];

/// Non-exportable P-256 keys addressed by PIV slot on one YubiKey.
pub struct YubiKeyKeyring {
    serial: Serial,
}

impl YubiKeyKeyring {
    pub fn new(serial: u32) -> Self {
        Self {
            serial: serial.into(),
        }
    }

    fn connect(&self) -> Result<YubiKey> {
        YubiKey::open_by_serial(self.serial).map_err(|error| {
            Error::YubiKey(format!("could not open device {}: {error}", self.serial))
        })
    }
}

impl Keyring for YubiKeyKeyring {
    fn set(&self, name: &str, key: &[u8]) -> Result<()> {
        if !key.is_empty() {
            return Err(Error::YubiKeyPrivateOperation);
        }
        let slot = slot_id(name)?;
        let mut device = self.connect()?;
        match piv::metadata(&mut device, slot) {
            Ok(_) => return Err(Error::YubiKeyOccupied(name.into())),
            Err(yubikey::Error::NotFound) => {}
            Err(error) => return Err(device_error(error)),
        }
        let management_key = credential("DEFRA_YUBIKEY_MANAGEMENT_KEY")?;
        let mut key_bytes = Zeroizing::new(vec![0; management_key.len() / 2]);
        hex::decode_to_slice(management_key.as_bytes(), key_bytes.as_mut_slice()).map_err(
            |_| Error::YubiKey("DEFRA_YUBIKEY_MANAGEMENT_KEY must be hex encoded".into()),
        )?;
        let metadata = piv::metadata(
            &mut device,
            SlotId::Management(ManagementSlotId::Management),
        )
        .map_err(device_error)?;
        let SlotAlgorithmId::Management(algorithm) = metadata.algorithm else {
            return Err(Error::YubiKey(
                "could not determine the management key algorithm".into(),
            ));
        };
        let management_key =
            MgmKey::from_bytes(&*key_bytes, Some(algorithm)).map_err(device_error)?;
        device.authenticate(&management_key).map_err(device_error)?;
        piv::generate(
            &mut device,
            slot,
            AlgorithmId::EccP256,
            PinPolicy::Always,
            TouchPolicy::Never,
        )
        .map_err(device_error)?;
        Ok(())
    }

    fn get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        let slot = slot_id(name)?;
        let point = read_public_key(&mut self.connect()?, slot, name)?;
        Ok(Zeroizing::new(point))
    }

    fn public_key(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        self.get(name)
    }

    fn get_private_key(&self, _name: &str) -> Result<Zeroizing<Vec<u8>>> {
        Err(Error::YubiKeyPrivateOperation)
    }

    fn delete(&self, _name: &str) -> Result<()> {
        Err(Error::YubiKeyPrivateOperation)
    }

    fn list(&self) -> Result<Vec<String>> {
        let mut device = self.connect()?;
        let mut names = Vec::new();
        for (name, slot) in SLOTS {
            match piv::metadata(&mut device, slot) {
                Ok(metadata) if generated_p256(&metadata) && metadata.public.is_some() => {
                    names.push(name.into());
                }
                Ok(_) | Err(yubikey::Error::NotFound) => {}
                Err(error) => return Err(device_error(error)),
            }
        }
        Ok(names)
    }

    fn sign(&self, name: &str, message: &[u8]) -> Result<Vec<u8>> {
        let slot = slot_id(name)?;
        let pin = credential("DEFRA_YUBIKEY_PIN")?;
        if !(6..=8).contains(&pin.len()) {
            return Err(Error::YubiKey(
                "DEFRA_YUBIKEY_PIN must contain 6 to 8 bytes".into(),
            ));
        }
        let mut device = self.connect()?;
        read_public_key(&mut device, slot, name)?;
        let pin_retries = device.get_pin_retries().map_err(device_error)?;
        if pin_retries < 2 {
            return Err(Error::YubiKey(format!(
                "refusing to verify the PIN with {pin_retries} retry remaining"
            )));
        }
        device.verify_pin(pin.as_bytes()).map_err(device_error)?;
        let signature = piv::sign_data(
            &mut device,
            &Sha256::digest(message),
            AlgorithmId::EccP256,
            slot,
        )
        .map_err(device_error)?;
        Ok(signature.to_vec())
    }
}

fn generated_p256(metadata: &piv::SlotMetadata) -> bool {
    matches!(
        metadata.algorithm,
        SlotAlgorithmId::Asymmetric(AlgorithmId::EccP256)
    ) && matches!(metadata.origin, Some(Origin::Generated))
}

fn read_public_key(device: &mut YubiKey, slot: SlotId, name: &str) -> Result<Vec<u8>> {
    let metadata = piv::metadata(device, slot).map_err(|error| match error {
        yubikey::Error::NotFound => Error::NotFound(name.into()),
        other => device_error(other),
    })?;
    if generated_p256(&metadata) {
        if let Some(public) = metadata.public {
            return Ok(public.subject_public_key.raw_bytes().to_vec());
        }
    }
    Err(Error::YubiKey(format!(
        "slot {name} must contain a P-256 key generated on the device"
    )))
}

fn slot_id(name: &str) -> Result<SlotId> {
    SLOTS
        .iter()
        .find_map(|(allowed, slot)| (*allowed == name).then_some(*slot))
        .ok_or_else(|| Error::YubiKey(format!("invalid slot {name}: use 9a or 9c")))
}

fn credential(name: &str) -> Result<Zeroizing<String>> {
    std::env::var(name)
        .map(Zeroizing::new)
        .map_err(|_| Error::YubiKey(format!("set {name} for this operation")))
}

fn device_error(error: yubikey::Error) -> Error {
    Error::YubiKey(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_operations_fail_without_opening_a_device() {
        let keyring = YubiKeyKeyring::new(1);
        for result in [
            keyring.set("9c", &[1; 32]),
            keyring.get_private_key("9c").map(drop),
            keyring.delete("9c"),
        ] {
            assert!(matches!(result, Err(Error::YubiKeyPrivateOperation)));
        }
    }

    #[test]
    fn sdk_apdu_traces_are_disabled() {
        assert!(log::STATIC_MAX_LEVEL < log::LevelFilter::Trace);
    }

    #[test]
    fn only_signing_slots_are_addressable() {
        assert!(matches!(slot_id("9a"), Ok(SlotId::Authentication)));
        assert!(matches!(slot_id("9c"), Ok(SlotId::Signature)));
        for name in ["9b", "9d", "9e", "f9", "peer-key", "../9c"] {
            assert!(slot_id(name).is_err(), "{name}");
        }
    }
}
