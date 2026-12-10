//! Which device's signature a certified term accepts.

use alloy_primitives::B256;
use commonware_codec::DecodeExt as _;
use vera_domain::{HomeSigner, LightBlockError, PublicKey, TermChange, TermCut};

use super::check_holder;

fn device(seed: u8) -> PublicKey {
    let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
    PublicKey::decode(key.verifying_key().to_bytes().to_vec()).unwrap()
}

fn held_by(holder: &PublicKey, term: u64) -> TermChange {
    TermChange {
        genesis_id: B256::repeat_byte(1),
        term,
        holder: B256::from_slice(holder.as_ref()),
        cut: TermCut {
            height: 7,
            block: B256::repeat_byte(2),
        },
    }
}

fn signed(by: &PublicKey, term: u64) -> HomeSigner {
    HomeSigner {
        device: by.clone(),
        term,
        height: 8,
    }
}

#[test]
fn a_revision_of_the_certified_term_signed_by_another_device_is_refused() {
    let (holder, other) = (device(1), device(2));
    let change = held_by(&holder, 3);
    assert!(check_holder(&change, &signed(&holder, 3)).is_ok());
    assert!(matches!(
        check_holder(&change, &signed(&other, 3)),
        Err(LightBlockError::NotTermHolder { term: 3 })
    ));
}

#[test]
fn a_revision_of_another_term_is_accepted_from_any_listed_device() {
    let (holder, other) = (device(1), device(2));
    let change = held_by(&holder, 3);
    assert!(check_holder(&change, &signed(&other, 2)).is_ok());
    assert!(check_holder(&change, &signed(&other, 4)).is_ok());
}
