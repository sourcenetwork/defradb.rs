use super::*;

fn failing(outcome: Option<WriteOutcome>) -> Failure {
    Failure {
        outcome,
        ..Failure::new(500, "the write failed")
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_import_refused_before_its_first_piece_reached_the_core_is_aborted() {
    assert_eq!(
        of_import(failing(None), false).outcome,
        Some(WriteOutcome::Aborted)
    );
    assert_eq!(
        of_import(failing(Some(WriteOutcome::Aborted)), false).outcome,
        Some(WriteOutcome::Aborted)
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_import_cut_after_a_piece_reached_the_core_is_indeterminate_whatever_the_core_says() {
    // A latched log says `aborted` of its own write, but earlier batches are stored.
    for said in [
        None,
        Some(WriteOutcome::Aborted),
        Some(WriteOutcome::Unknown),
    ] {
        assert_eq!(
            of_import(failing(said), true).outcome,
            Some(WriteOutcome::Indeterminate),
            "the core said {said:?}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_import_whose_end_arrived_is_not_cut_and_a_chain_upload_is() {
    // The commit of an import may be in flight once its end arrived, so the
    // caller is told what it did; a chain upload has nothing committed.
    fn cuttable<S>() -> bool
    where
        S: Sink,
    {
        S::CUTTABLE_FINISH
    }
    assert!(!cuttable::<ImportSink>());
    assert!(cuttable::<ChainSink>());
}
