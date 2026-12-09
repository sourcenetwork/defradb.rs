use db::chunk::id::chunk_doc_id;

fn id(parts: [&str; 4]) -> String {
    chunk_doc_id(parts[0], parts[1], parts[2], parts[3], None)
        .unwrap()
        .to_string()
}

#[test]
fn the_same_parts_give_the_same_id() {
    let parts = ["col", "bae-parent", "bafy-source", "hash"];
    assert_eq!(id(parts), id(parts));
}

#[test]
fn every_part_changes_the_id() {
    let base = ["col", "bae-parent", "bafy-source", "hash"];
    for i in 0..base.len() {
        let mut other = base;
        other[i] = "other";
        assert_ne!(id(base), id(other), "part {i}");
    }
}

#[test]
fn moving_bytes_between_parts_changes_the_id() {
    assert_ne!(id(["ab", "c", "s", "h"]), id(["a", "bc", "s", "h"]));
}

#[test]
fn a_switched_embedding_generation_changes_the_id() {
    let parts = ["col", "bae-parent", "bafy-source", "hash"];
    let first = chunk_doc_id(parts[0], parts[1], parts[2], parts[3], None).unwrap();
    let switched =
        chunk_doc_id(parts[0], parts[1], parts[2], parts[3], Some("generation")).unwrap();
    assert_ne!(first, switched);
}
