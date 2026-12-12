//! `defradb identity new|export --keyring-backend yubikey` without a card
//! (`defra.identity.yubikey.provision`, `.occupied`, `.export`): the CLI's own
//! provisioning and export run against a simulated PIV slot, so the checks and
//! the printed identity are the ones an operator gets.
//!
//! No physical card is involved and none is claimed: the simulated slot never
//! reaches PC/SC. The card-only paths (opening a reader, PIV APDUs) are covered
//! by the unit tests in `keyring`, which need no card either.

use std::sync::atomic::{AtomicBool, Ordering};

use cli::commands::identity::IdentityNewArgs;
use cli::commands::yubikey::{export_line, provision};
use crypto::keys::{
    secp256r1::{Secp256r1PrivateKey, Secp256r1PublicKey},
    PrivateKey,
};
use keyring::Keyring;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;
use zeroize::Zeroizing;

use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Provisions slot 9c, provisions it again, then exports it, reporting each
/// outcome.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PivSlot {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

/// A PIV slot that generates a fixed P-256 key and refuses a second
/// generation, as a card with one occupied slot does.
struct SimulatedSlot {
    key: Secp256r1PrivateKey,
    generated: AtomicBool,
}

impl SimulatedSlot {
    fn new() -> Self {
        Self {
            key: Secp256r1PrivateKey::from_bytes(&[42; 32]).expect("test P-256 key"),
            generated: AtomicBool::new(false),
        }
    }
}

impl Keyring for SimulatedSlot {
    fn set(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
        assert_eq!(name, "9c", "the scenario provisions slot 9c");
        assert!(key.is_empty(), "PIV generation takes no private bytes");
        if self.generated.swap(true, Ordering::SeqCst) {
            return Err(keyring::Error::YubiKeyOccupied(name.into()));
        }
        Ok(())
    }

    fn get(&self, _name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        Err(keyring::Error::YubiKeyPrivateOperation)
    }

    fn get_private_key(&self, _name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        Err(keyring::Error::YubiKeyPrivateOperation)
    }

    fn public_key(&self, name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        if !self.generated.load(Ordering::SeqCst) {
            return Err(keyring::Error::NotFound(name.into()));
        }
        let point = Secp256r1PublicKey::from_bytes(self.key.public_key().raw())
            .expect("P-256 public key")
            .underlying()
            .to_sec1_point(false);
        Ok(Zeroizing::new(point.as_bytes().to_vec()))
    }

    fn sign(&self, _name: &str, _message: &[u8]) -> keyring::Result<Vec<u8>> {
        unreachable!("provisioning and export do not sign")
    }

    fn delete(&self, _name: &str) -> keyring::Result<()> {
        Err(keyring::Error::YubiKeyPrivateOperation)
    }

    fn list(&self) -> keyring::Result<Vec<String>> {
        Ok(Vec::new())
    }
}

fn args() -> IdentityNewArgs {
    IdentityNewArgs {
        key_type: Some("p256".into()),
        name: Some("9c".into()),
        output_key: false,
        output: "json".into(),
    }
}

impl Op for PivSlot {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, _state: &State) -> Result<Value, Failure> {
        let slot = SimulatedSlot::new();
        let generated =
            provision(&slot, &args()).map_err(|error| Failure::operation(error.to_string()))?;
        let generated: Value = serde_json::from_str(&generated).map_err(|error| {
            Failure::operation(format!("identity new printed {generated}: {error}"))
        })?;
        let second_provisioning = provision(&slot, &args())
            .err()
            .map(|error| error.to_string());
        let exported = export_line(&slot, "9c", "text")
            .map_err(|error| Failure::operation(error.to_string()))?;
        Ok(serde_json::json!({
            "did": generated["did"],
            "publicKey": generated["publicKey"],
            "secondProvisioning": second_provisioning,
            "exported": exported,
        }))
    }
}

impl Action for PivSlot {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
