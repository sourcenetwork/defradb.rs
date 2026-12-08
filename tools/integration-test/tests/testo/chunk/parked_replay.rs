use integration_test::actions::ParkedChunkReplay;
use integration_test::test_case::TestCase;
use integration_test::ClientType;

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_parked_custom_chunk_cannot_change_after_registration() {
    run(
        integration_test::scenario_id!(),
        [
            ParkedChunkReplay::PeerChanged,
            ParkedChunkReplay::PeerChanged,
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_parked_first_block_replays_its_vector_as_a_live_merge_takes_it() {
    run(
        integration_test::scenario_id!(),
        [ParkedChunkReplay::Vector, ParkedChunkReplay::Vector],
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_parked_vector_under_a_later_composite_cannot_change() {
    run(
        integration_test::scenario_id!(),
        [
            ParkedChunkReplay::VectorUnderHeads,
            ParkedChunkReplay::VectorUnderHeads,
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_relinked_parked_vector_stays_a_first_block() {
    run(
        integration_test::scenario_id!(),
        [
            ParkedChunkReplay::VectorRelinked,
            ParkedChunkReplay::VectorRelinked,
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn an_encrypted_partial_chunk_replays_when_checked_fields_agree() {
    run(
        integration_test::scenario_id!(),
        [
            ParkedChunkReplay::PeerComposite,
            ParkedChunkReplay::PeerLinked,
        ],
    );
}

fn run(id: &'static str, actions: [ParkedChunkReplay; 2]) {
    let mut case = TestCase::from_actions(actions.into_iter().map(Into::into).collect());
    case.client_types = Some(&[ClientType::InProcess]);
    case.without_db = true;
    case.id = id;
    case.execute();
}
