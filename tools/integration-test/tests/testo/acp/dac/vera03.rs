//! Live provider contracts for Vera 0.3 device-local homes.

use integration_test::test_case::State;
use testo::prelude::*;

mod idle;
mod pending;
mod support;
mod terms;

#[test]
#[mantra_macros::req_test("defra.acp.vera_idle_home")]
fn an_idle_local_home_refreshes_a_current_policy_read() {
    testo::action::execute::<State, idle::IdleHome, idle::IdleHome>(
        State::default(),
        &[ActionInstance::Sync(idle::IdleHome)],
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_hybrid_pending_create")]
fn a_journaled_hybrid_policy_create_is_reported_as_pending() {
    testo::action::execute::<State, pending::HybridPending, pending::HybridPending>(
        State::default(),
        &[ActionInstance::Sync(pending::HybridPending)],
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_home_terms")]
fn a_home_publishes_the_term_its_takeover_accepted() {
    testo::action::execute::<State, terms::PublishedTerm, terms::PublishedTerm>(
        State::default(),
        &[ActionInstance::Sync(terms::PublishedTerm)],
    );
}
