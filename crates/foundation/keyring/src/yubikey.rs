use std::fs::{File, TryLockError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use yubikey::{
    piv::{self, AlgorithmId, ManagementSlotId, Origin, SlotAlgorithmId, SlotId},
    MgmKey, PinPolicy, Serial, TouchPolicy, YubiKey,
};
use zeroize::Zeroizing;

mod claim;

use self::claim::{lock_path, open_claim};
use crate::{Error, Keyring, Result};

const SLOTS: [(&str, SlotId); 2] = [("9a", SlotId::Authentication), ("9c", SlotId::Signature)];

/// How long a signing or provisioning call waits for another process to finish
/// with the card before giving up: a PIN check that waits forever on a wedged
/// process would hang the caller.
const DEVICE_LOCK_WAIT: Duration = Duration::from_secs(30);

/// The fewest PIN retries a signature may start with. One wrong PIN leaves one
/// fewer, and the card blocks at zero until an operator enters the PUK, so a
/// call that would spend the last one is refused instead.
const PIN_RETRY_FLOOR: u8 = 2;

/// A held claim on one card, across processes.
///
/// The PIN retry counter lives on the card, so the check that refuses below
/// two retries means nothing unless the verification that spends a retry
/// happens under the same claim: two processes that each read two retries
/// would spend the last two and leave the PIN blocked. Signing therefore holds
/// this from before the retry check until `sign_data` returns.
///
/// Provisioning holds it too, from before the empty-slot check until
/// `piv::generate` returns: generation replaces whatever the slot holds, so
/// two provisioners that both saw an empty slot would let the second destroy
/// the first key, which is not exportable.
///
/// Other PC/SC clients (`ykman`, `yubico-piv-tool`, a browser) do not take
/// this claim and can still interleave a verification with ours.
struct DeviceLock {
    _file: File,
}

trait PinDevice {
    fn remaining_retries(&mut self) -> Result<u8>;
    fn send_pin(&mut self, pin: &[u8]) -> Result<()>;
}

impl PinDevice for YubiKey {
    fn remaining_retries(&mut self) -> Result<u8> {
        self.get_pin_retries().map_err(device_error)
    }

    fn send_pin(&mut self, pin: &[u8]) -> Result<()> {
        self.verify_pin(pin).map_err(device_error)
    }
}

impl DeviceLock {
    fn verify_pin(&self, device: &mut impl PinDevice, pin: &[u8]) -> Result<()> {
        check_pin_retries(device.remaining_retries()?)?;
        device.send_pin(pin)
    }

    /// Claim the card with `serial`, waiting for another holder up to
    /// [`DEVICE_LOCK_WAIT`].
    fn acquire(serial: u32) -> Result<Self> {
        Self::acquire_with_wait(serial, DEVICE_LOCK_WAIT)
    }

    fn acquire_with_wait(serial: u32, wait: Duration) -> Result<Self> {
        let path = lock_path(serial)?;
        let file = open_claim(&path).map_err(|error| {
            Error::YubiKey(format!("could not open {}: {error}", path.display()))
        })?;
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(Error::YubiKey(format!(
                        "device {serial} is still held by another process after {}s",
                        wait.as_secs()
                    )));
                }
                Err(TryLockError::Error(error)) => {
                    return Err(Error::YubiKey(format!(
                        "could not claim device {serial}: {error}"
                    )));
                }
            }
        }
    }
}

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

/// The provisioning steps, so a test can order them without a card.
trait SlotDevice {
    /// Whether the slot already holds a key.
    fn occupied(&mut self, slot: SlotId) -> Result<bool>;

    /// Authenticate with `DEFRA_YUBIKEY_MANAGEMENT_KEY`.
    fn authenticate(&mut self) -> Result<()>;

    /// Generate a non-exportable P-256 key in `slot`, replacing what it holds.
    fn generate(&mut self, slot: SlotId) -> Result<()>;
}

impl SlotDevice for YubiKey {
    fn occupied(&mut self, slot: SlotId) -> Result<bool> {
        match piv::metadata(self, slot) {
            Ok(_) => Ok(true),
            Err(yubikey::Error::NotFound) => Ok(false),
            Err(error) => Err(device_error(error)),
        }
    }

    fn authenticate(&mut self) -> Result<()> {
        let management_key = credential("DEFRA_YUBIKEY_MANAGEMENT_KEY")?;
        let mut key_bytes = Zeroizing::new(vec![0; management_key.len() / 2]);
        hex::decode_to_slice(management_key.as_bytes(), key_bytes.as_mut_slice()).map_err(
            |_| Error::YubiKey("DEFRA_YUBIKEY_MANAGEMENT_KEY must be hex encoded".into()),
        )?;
        let metadata = piv::metadata(self, SlotId::Management(ManagementSlotId::Management))
            .map_err(device_error)?;
        let SlotAlgorithmId::Management(algorithm) = metadata.algorithm else {
            return Err(Error::YubiKey(
                "could not determine the management key algorithm".into(),
            ));
        };
        let management_key =
            MgmKey::from_bytes(&*key_bytes, Some(algorithm)).map_err(device_error)?;
        YubiKey::authenticate(self, &management_key).map_err(device_error)
    }

    fn generate(&mut self, slot: SlotId) -> Result<()> {
        piv::generate(
            self,
            slot,
            AlgorithmId::EccP256,
            PinPolicy::Always,
            TouchPolicy::Never,
        )
        .map(|_| ())
        .map_err(device_error)
    }
}

/// Generate the key of `name` in the card with `serial`, or refuse because the
/// slot already holds one.
///
/// The claim is held from before the empty-slot check until generation
/// returns, and the device is opened after it: `piv::generate` replaces
/// whatever the slot holds, so two provisioners that both read an empty slot
/// would let the second destroy the first key, which cannot be exported again.
fn provision<D>(serial: u32, name: &str, open: impl FnOnce() -> Result<D>) -> Result<()>
where
    D: SlotDevice,
{
    let slot = slot_id(name)?;
    let _claim = DeviceLock::acquire(serial)?;
    let mut device = open()?;
    if device.occupied(slot)? {
        return Err(Error::YubiKeyOccupied(name.into()));
    }
    device.authenticate()?;
    device.generate(slot)
}

impl Keyring for YubiKeyKeyring {
    fn set(&self, name: &str, key: &[u8]) -> Result<()> {
        if !key.is_empty() {
            return Err(Error::YubiKeyPrivateOperation);
        }
        provision(self.serial.0, name, || self.connect())
    }

    fn create(&self, name: &str, key: &[u8]) -> Result<()> {
        self.set(name, key)
    }

    fn get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        let _ = slot_id(name)?;
        Err(Error::YubiKeyPrivateOperation)
    }

    fn public_key(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        let slot = slot_id(name)?;
        let point = read_public_key(&mut self.connect()?, slot, name)?;
        Ok(Zeroizing::new(point))
    }

    fn get_private_key(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        let _ = slot_id(name)?;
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
        // Held from the retry check through the signature: a retry spent
        // outside the claim could take the last one another process is
        // deciding on.
        let claim = DeviceLock::acquire(self.serial.0)?;
        let mut device = self.connect()?;
        read_public_key(&mut device, slot, name)?;
        claim.verify_pin(&mut device, pin.as_bytes())?;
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

/// Refuse a PIN verification that would spend the card's last retries.
///
/// The card blocks the PIN at zero, and unblocking needs the PUK and an
/// operator, so a wrong PIN with one retry left must not be sent.
fn check_pin_retries(pin_retries: u8) -> Result<()> {
    if pin_retries < PIN_RETRY_FLOOR {
        let reason = if pin_retries == 0 {
            "PIN blocked; use the PUK to unblock it with YubiKey tooling"
        } else {
            "one PIN retry remains; verify the correct PIN with YubiKey tooling before signing"
        };
        return Err(Error::YubiKey(reason.into()));
    }
    Ok(())
}

fn device_error(error: yubikey::Error) -> Error {
    Error::YubiKey(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    #[test]
    fn private_operations_fail_without_opening_a_device() {
        let keyring = YubiKeyKeyring::new(1);
        for result in [
            keyring.set("9c", &[1; 32]),
            keyring.get("9c").map(drop),
            keyring.get_private_key("9c").map(drop),
            keyring.delete("9c"),
        ] {
            assert!(matches!(result, Err(Error::YubiKeyPrivateOperation)));
        }
    }

    #[test]
    fn every_process_claims_the_same_file_for_one_card() {
        // `TMPDIR` is per-process: a claim under it would let two processes hold
        // one card at once and both spend the PIN retries.
        let path = lock_path(4242).unwrap();
        #[cfg(unix)]
        assert_eq!(
            path,
            std::path::Path::new("/tmp/defradb-yubikey-4242.lock"),
            "the claim must live where every process reaches it"
        );
        assert!(path.is_absolute());
        assert_ne!(path, lock_path(4243).unwrap(), "one file per card");
    }

    #[test]
    fn a_held_card_refuses_a_second_claim_at_the_deadline() {
        let _held = DeviceLock::acquire(4243).unwrap();
        let error = DeviceLock::acquire_with_wait(4243, Duration::ZERO)
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "YubiKey: device 4243 is still held by another process after 0s"
        );
    }

    #[test]
    fn a_second_claim_on_a_card_waits_for_the_first() {
        // The retry check only protects the card if the verification spending a
        // retry happens under the same claim; a second holder must wait.
        let held = DeviceLock::acquire(4242).unwrap();
        let (claimed, waited) = std::sync::mpsc::channel();
        let second = std::thread::spawn(move || {
            let _claim = DeviceLock::acquire(4242).unwrap();
            claimed.send(()).unwrap();
        });
        assert!(
            waited.recv_timeout(Duration::from_millis(200)).is_err(),
            "the second claim got the card while the first held it"
        );
        drop(held);
        waited.recv_timeout(DEVICE_LOCK_WAIT).unwrap();
        second.join().unwrap();
    }

    /// A card with one slot, shared by the devices two provisioners open.
    #[derive(Clone, Default)]
    struct FakeCard {
        generated: Arc<AtomicBool>,
        generates: Arc<AtomicUsize>,
    }

    impl SlotDevice for FakeCard {
        fn occupied(&mut self, _slot: SlotId) -> Result<bool> {
            // A real card takes a PC/SC round trip here, which is the window in
            // which a second provisioner reads the same empty slot.
            std::thread::sleep(Duration::from_millis(30));
            Ok(self.generated.load(Ordering::SeqCst))
        }

        fn authenticate(&mut self) -> Result<()> {
            Ok(())
        }

        fn generate(&mut self, _slot: SlotId) -> Result<()> {
            self.generates.fetch_add(1, Ordering::SeqCst);
            self.generated.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn two_provisioners_cannot_both_generate_into_one_slot() {
        // `piv::generate` replaces what the slot holds, and the key it destroys
        // is not exportable, so a second caller that read the slot before the
        // first generated must be refused rather than overwrite it.
        const SERIAL: u32 = 900_001;
        let card = FakeCard::default();
        let mut handles = Vec::new();
        for _ in 0..2 {
            let card = card.clone();
            handles.push(std::thread::spawn(move || {
                provision(SERIAL, "9c", || Ok(card))
            }));
        }
        let outcomes: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        let generated = card.generates.load(Ordering::SeqCst);
        let occupied = outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Err(Error::YubiKeyOccupied(name)) if name == "9c"))
            .count();
        assert_eq!(
            generated, 1,
            "one slot generated {generated} keys: outcomes {outcomes:?}"
        );
        assert_eq!(
            occupied, 1,
            "the second provisioner must be refused as occupied: {outcomes:?}"
        );
    }

    #[test]
    fn an_occupied_slot_is_refused_before_the_management_key_is_read() {
        // Provisioning an occupied slot must not authenticate (and so must not
        // need `DEFRA_YUBIKEY_MANAGEMENT_KEY`), and must not generate.
        const SERIAL: u32 = 900_002;
        let card = FakeCard::default();
        card.generated.store(true, Ordering::SeqCst);
        let error = provision(SERIAL, "9c", || Ok(card.clone())).unwrap_err();
        assert_eq!(error.to_string(), "YubiKey slot 9c is already occupied");
        assert_eq!(card.generates.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_signature_below_the_retry_floor_is_refused_without_sending_the_pin() {
        // The order (retry count read before sending the PIN) is asserted in
        // `DeviceLock::verify_pin`; `sign` calls this helper and is card-bound.
        struct PinCounter {
            retries: u8,
            checked: bool,
            sent: bool,
        }

        impl PinDevice for PinCounter {
            fn remaining_retries(&mut self) -> Result<u8> {
                self.checked = true;
                Ok(self.retries)
            }

            fn send_pin(&mut self, _pin: &[u8]) -> Result<()> {
                assert!(self.checked);
                self.sent = true;
                Ok(())
            }
        }

        let claim = DeviceLock::acquire(900_003).unwrap();
        for retries in 0..=3 {
            let mut card = PinCounter {
                retries,
                checked: false,
                sent: false,
            };
            let result = claim.verify_pin(&mut card, b"123456");
            assert!(card.checked);
            assert_eq!(card.sent, retries >= 2);
            if retries < 2 {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(if retries == 0 { "PUK" } else { "one PIN retry" }));
            } else {
                result.unwrap();
            }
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
