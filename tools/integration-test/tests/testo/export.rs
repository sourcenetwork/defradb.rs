use integration_test::actions::{Actions, AddDoc, CutStoreRestoreShort};
use integration_test::export::{describe, from_wire, to_wire, v, WireStep};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use serde_json::json;

#[test]
fn action_exports_in_the_corpus_shape_and_maps_retry_twins() {
    let built = AddDoc {
        collection: "Users".to_owned(),
        doc_map: Some(json!({"name": "Fred"})),
        expected_data: json!({"docIDs": [m::cid()]}),
        common: Common {
            retry: true,
            capture: captures([("id", "/docIDs/0")]),
            unordered: vec!["/a".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let text = serde_json::to_value(to_wire(&built, &[v("document.create")])).expect("serialize");
    assert_eq!(text["op"], "document.createWithRetry");
    assert_eq!(text["args"]["collection"], "Users");
    assert_eq!(text["capture"]["id"], "/docIDs/0");
    assert_eq!(text["unordered"], json!(["/a"]));
    let wire: WireStep = serde_json::from_value(text).expect("parse");
    assert_eq!(
        from_wire::<AddDoc>(&wire, &[v("document.create")]).unwrap(),
        built
    );
}

#[test]
fn the_reopen_gate_actions_survive_export() {
    use integration_test::actions::{Actions, ExpectHeldCompiledQueryRan, WaitCompiledQueryHeld};
    // The export writes a scenario through `Actions::wires`, which returns nothing for an action
    // with no registry entry: that is how the reopen scenario lost these two. Both must come out as
    // their own step, not as no step at all.
    let actions = [
        Actions::from(WaitCompiledQueryHeld::default()),
        Actions::from(ExpectHeldCompiledQueryRan::default()),
    ];
    let ops: Vec<String> = actions
        .iter()
        .flat_map(Actions::wires)
        .map(|step| step.op)
        .collect();
    assert_eq!(
        ops,
        [
            "node.waitCompiledQueryHeld",
            "node.expectHeldCompiledQueryRan"
        ],
        "the gate actions must export as steps, or the reopen scenario drops them"
    );
}

/// A store restore cut short exports as a step of its own, which reads back
/// as the same action, so an exported scenario still marks the store
/// directory before the node it expects to refuse it starts.
#[test]
fn a_store_restore_cut_short_exports_and_reads_back() {
    let wires = Actions::from(CutStoreRestoreShort::default()).wires();
    assert_eq!(
        wires
            .iter()
            .map(|wire| wire.op.as_str())
            .collect::<Vec<_>>(),
        ["storage.backupRestoreCutShort"]
    );
    assert_eq!(
        describe("storage.backupRestoreCutShort").map(|described| described.type_name),
        Some("CutStoreRestoreShort")
    );
}
