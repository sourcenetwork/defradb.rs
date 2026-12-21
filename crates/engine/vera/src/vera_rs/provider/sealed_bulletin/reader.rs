//! A device's proof that it accepts a sealed bulletin reader key.

use acp_light_client::ModuleId;
use vera_client::bulletin::sealed::{DeviceEncryptionKey, ReaderPossession, SealedPostError};
use vera_modules::vera::devices::{device_key, DeviceRecord};

use super::{decode_record, namespace_id, SealedBulletinError, VeraRsProvider};

#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "hosts branch on the sealed bulletin refusal (recipients, changed state)"
    )
)]
impl VeraRsProvider {
    /// Sign `key`'s public half as the reader key of `device` in
    /// `namespace`, under the device's admission at the active certified
    /// revision.
    ///
    /// The device runs this with its own Ed25519 device key, the key the
    /// device set lists, and hands the result to the namespace owner, who
    /// submits it with [`super::SealedBulletinCommand::SetReader`]. Vera
    /// registers no reader key without it, so an owner cannot bind a device
    /// to a key the device never accepted. The proof names the genesis, the
    /// namespace and the admission: a device removed and admitted again
    /// signs anew.
    pub async fn prove_sealed_bulletin_reader(
        &self,
        namespace: &str,
        device: &ed25519_dalek::SigningKey,
        key: &DeviceEncryptionKey,
    ) -> Result<ReaderPossession, SealedBulletinError> {
        let namespace = namespace_id(namespace)?;
        let genesis_id = self.sealed_bulletin_genesis()?;
        let epoch = self.admitted().await?;
        let listed = device.verifying_key().to_bytes();
        let (root, records) = self
            .sealed_bulletin_records(&[(ModuleId::Vera, device_key(&listed))])
            .await?;
        let admission = records
            .first()
            .and_then(decode_record::<DeviceRecord>)
            .filter(|record| record.removed.is_none())
            .ok_or(SealedBulletinError::InvalidRecipients)?
            .admission;
        self.check_sealed_bulletin_revision(root, epoch)?;
        Ok(
            ReaderPossession::sign(device, genesis_id, &namespace, admission, key)
                .map_err(SealedPostError::from)?,
        )
    }
}
