use vera_domain::FinalityTrust as _;

use super::*;
use crate::vera_rs::test_home::TestHome;

fn refusal(trust: &ForeignHomeTrust) -> String {
    match trust.schedule() {
        Err(ProviderError::Config(message)) => message,
        other => panic!("expected a configuration refusal, got {other:?}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.foreign_home_trust")]
fn a_homes_committee_of_epoch_zero_verifies_its_blocks_with_no_key_before_it() {
    let home = TestHome::new(7);
    let history = home.chain(3, 0x11);
    let schedule = home
        .trust(&history[0])
        .schedule()
        .expect("the trust verifies");
    assert_eq!(schedule.genesis().0 .0, history[0].id().0 .0);
    for block in &history[1..] {
        let verified = schedule
            .finalized_block(&home.light_block(block))
            .expect("the committee of epoch 0 verifies the block");
        assert_eq!(verified.id(), block.id());
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.foreign_home_trust")]
fn a_trust_whose_commitment_differs_is_refused_before_any_read() {
    let home = TestHome::new(7);
    let history = home.chain(1, 0x11);
    let mut trust = home.trust(&history[0]);
    trust.activation_commitment[0] ^= 1;
    let message = refusal(&trust);
    assert!(
        message.starts_with(&format!(
            "the foreign home's trust does not verify against its genesis 0x{}: ",
            hex::encode(trust.genesis)
        )),
        "{message}"
    );
    assert!(
        message.ends_with("take the home's trust root from its genesis record again"),
        "{message}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.foreign_home_trust")]
fn a_committee_of_another_genesis_is_refused() {
    let home = TestHome::new(7);
    let history = home.chain(1, 0x11);
    let other = home.chain(1, 0x22);
    let mut trust = home.trust(&history[0]);
    trust.genesis = other[1].id().0 .0;
    assert!(refusal(&trust).contains("does not verify against its genesis"));
}

#[test]
#[mantra_macros::req_test("defra.acp.foreign_home_trust")]
fn a_block_signed_by_a_device_the_committee_does_not_list_is_refused() {
    let home = TestHome::new(7);
    let stranger = TestHome::new(9);
    let history = home.chain(2, 0x11);
    let schedule = home.schedule(&history[0]);
    stranger.trust(&history[0]);
    assert!(schedule
        .finalized_block(&stranger.light_block(&history[1]))
        .is_err());
}
