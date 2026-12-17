use std::{sync::Arc, time::Duration};

use crypto::keys::{
    secp256r1::{Secp256r1PrivateKey, Secp256r1PublicKey},
    PrivateKey,
};
use identity::{Identity, KeyringIdentity};
use keyring::{KeyHandle, KeyType, Keyring};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;
use zeroize::Zeroizing;

use crate::client_type::ClientType;
use crate::node_scope::NodeScope;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Exercises KeyHandle and the public HTTP bearer path with a simulated PIV signer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PivBearer {
    pub expected_data: Value,
    #[serde(flatten)]
    pub common: Common,
}

struct PivSlot {
    public_key: Vec<u8>,
    signer: Secp256r1PrivateKey,
}

impl Keyring for PivSlot {
    fn set(&self, _name: &str, _bytes: &[u8]) -> keyring::Result<()> {
        Err(keyring::Error::YubiKeyPrivateOperation)
    }

    fn get(&self, _name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        Err(keyring::Error::YubiKeyPrivateOperation)
    }

    fn get_private_key(&self, _name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        Err(keyring::Error::YubiKeyPrivateOperation)
    }

    fn public_key(&self, _name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        Ok(Zeroizing::new(self.public_key.clone()))
    }

    fn sign(&self, _name: &str, data: &[u8]) -> keyring::Result<Vec<u8>> {
        self.signer
            .sign(data)
            .map_err(|e| keyring::Error::YubiKey(e.to_string()))
    }

    fn list(&self) -> keyring::Result<Vec<String>> {
        Ok(vec!["9c".into()])
    }

    fn delete(&self, _name: &str) -> keyring::Result<()> {
        Err(keyring::Error::YubiKeyPrivateOperation)
    }
}

impl PivBearer {
    pub fn did() -> String {
        fixture_key().public_key().did().expect("test DID")
    }
}

fn fixture_key() -> Secp256r1PrivateKey {
    Secp256r1PrivateKey::from_bytes(&[42; 32]).expect("test P-256 key")
}

impl Op for PivBearer {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        let node = self.common.node();
        let audience = match state.client_type() {
            ClientType::InProcess => "in-process".to_owned(),
            ClientType::RustHttp | ClientType::GoHttp => {
                let url = state.url_on(node)?;
                let (_, audience) = url.split_once("://").expect("HTTP node URL");
                audience.to_owned()
            }
            _ => return Err(Failure::unsupported("PIV bearer client")),
        };
        let signer = fixture_key();
        let public_key = signer.public_key();
        let uncompressed = Secp256r1PublicKey::from_bytes(public_key.raw())
            .expect("P-256 public key")
            .underlying()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec();
        let expected_did = public_key.did().expect("test DID");
        let switched = PivSlot {
            public_key: uncompressed.clone(),
            signer: Secp256r1PrivateKey::from_bytes(&[7; 32]).expect("replacement P-256 key"),
        };
        let slot = PivSlot {
            public_key: uncompressed,
            signer,
        };
        let load = |slot| {
            let handle = KeyHandle::new(Arc::new(slot), "9c", KeyType::Secp256r1).unwrap();
            assert!(matches!(
                handle.get_key_bytes(),
                Err(keyring::Error::YubiKeyPrivateOperation)
            ));
            KeyringIdentity::new(handle).unwrap()
        };
        let identity = load(slot);
        assert_eq!(identity.did().unwrap().as_str(), expected_did);
        let mint = |identity: &KeyringIdentity| {
            identity::new_token(
                identity,
                Duration::from_secs(60),
                Some(audience.clone()),
                None,
            )
        };
        let error = mint(&load(switched)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "token encoding failed: signing failed: crypto error: keyring signature does not match the identity public key"
        );
        let token = String::from_utf8(mint(&identity).unwrap()).unwrap();
        let verified = identity::auth::verify_bearer(&token, &[audience.as_str()]).unwrap();
        assert_eq!(verified.did.as_str(), expected_did);

        const READ: &str = "query { Users { name } }";
        if state.client_type() == ClientType::InProcess {
            let scope = NodeScope {
                did: Some(verified.did),
                bearer: Some(token),
                signing: None,
                txn: None,
                origin: None,
                collection_version: None,
            };
            let node = state.node_on(node)?;
            let response = state.block_on(
                scope
                    .on(&node)
                    .execute_request(defra_node::QueryRequest::new(READ)),
            );
            return match response.errors.first() {
                Some(error) => Err(Failure::operation(error.message.clone())),
                None => Ok(response.data.unwrap_or(Value::Null)),
            };
        }

        let response = state
            .http_bearer(node, token, |client| async move {
                client.graphql(READ, None, None, None).await
            })?
            .map_err(|error| Failure::operation(error.to_string()))?;
        match response.errors.first() {
            Some(error) => Err(Failure::operation(error.message.clone())),
            None => Ok(response.data.unwrap_or(Value::Null)),
        }
    }
}

impl Action for PivBearer {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
