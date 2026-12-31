//! An index keeps the `lBuild` it was created with when the default changes.
//!
//! An index created through the index API without a DiskANN block stored none
//! while `lBuild` defaulted to 100, so the engine ran it with 100. It must
//! keep running with 100 once new indexes default to 64.

use db::index::vector::index::VectorIndex;
use schema::IndexDescription;

const SHORT_ID: u32 = 7;

fn stored(kind_description: &str) -> IndexDescription {
    serde_json::from_str(&format!(
        r#"{{"Name":"by_embedding","ID":1,"Fields":[{{"Name":"embedding","Descending":false}}],"Kind":1,"KindDescription":{kind_description},"Unique":false}}"#
    ))
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn an_index_stored_without_a_diskann_block_runs_with_100() {
    let desc = stored(r#"{"Algorithm":"DISKANN","Metric":"COSINE","Dimensions":4}"#);
    let index = VectorIndex::try_new(SHORT_ID, desc).unwrap();
    assert_eq!(index.diskann_params().l_build, 100);
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn an_index_stored_with_its_l_build_runs_with_it() {
    for l_build in [64, 100, 128] {
        let desc = stored(&format!(
            r#"{{"Algorithm":"DISKANN","Metric":"COSINE","Dimensions":4,"DISKANN":{{"R":64,"LBuild":{l_build},"LSearch":100,"AlphaPercent":120,"M":0,"SampleBytes":134217728,"ResidentCodes":false}}}}"#
        ));
        let index = VectorIndex::try_new(SHORT_ID, desc).unwrap();
        assert_eq!(index.diskann_params().l_build, l_build);
    }
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_stored_diskann_block_always_carries_its_l_build() {
    let params = serde_json::to_value(schema::DiskAnnParams::default()).unwrap();
    assert_eq!(params["LBuild"], 64);
}
