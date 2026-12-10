use integration_test::actions::ParkedChunkReplay;
use integration_test::test_case::TestCase;
use integration_test::ClientType;

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_parked_custom_chunk_cannot_change_after_registration() {
    run(
        integration_test::scenario_id!(),
        [ParkedChunkReplay::NoVector, ParkedChunkReplay::PeerChanged],
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_parked_vector_replays_as_a_peer_vector_merges() {
    run(
        integration_test::scenario_id!(),
        [ParkedChunkReplay::Vector, ParkedChunkReplay::Vector],
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_parked_vector_replaces_the_vector_of_an_existing_chunk() {
    run(
        integration_test::scenario_id!(),
        [
            ParkedChunkReplay::VectorOnExisting,
            ParkedChunkReplay::VectorOnExisting,
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_relinked_parked_vector_writes_one_record() {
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

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.parked_guard")]
fn a_parked_vector_that_skips_the_merge_check_is_refused_at_replay() {
    run(
        integration_test::scenario_id!(),
        [ParkedChunkReplay::OpsNoVector, ParkedChunkReplay::Vector],
    );
}

fn run(id: &'static str, actions: [ParkedChunkReplay; 2]) {
    let mut case = TestCase::from_actions(actions.into_iter().map(Into::into).collect());
    case.client_types = Some(&[ClientType::InProcess]);
    case.without_db = true;
    case.id = id;
    case.execute();
}
