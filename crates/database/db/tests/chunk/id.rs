//! Generation-scoped chunk DocID derivation without the embedding vector.

use db::chunk::id::chunk_doc_id;

#[test]
fn chunk_id_is_deterministic_and_generation_scoped() {
    let gen0_a = chunk_doc_id("col-1", "", "bae-parent", "bafy-src", "hash-1").unwrap();
    let gen0_b = chunk_doc_id("col-1", "", "bae-parent", "bafy-src", "hash-1").unwrap();
    assert_eq!(gen0_a, gen0_b);

    let gen1 = chunk_doc_id("col-1", "gen-1", "bae-parent", "bafy-src", "hash-1").unwrap();
    assert_ne!(gen0_a, gen1);

    let other_col = chunk_doc_id("col-2", "", "bae-parent", "bafy-src", "hash-1").unwrap();
    let other_parent = chunk_doc_id("col-1", "", "bae-other", "bafy-src", "hash-1").unwrap();
    let other_source = chunk_doc_id("col-1", "", "bae-parent", "bafy-other", "hash-1").unwrap();
    let other_hash = chunk_doc_id("col-1", "", "bae-parent", "bafy-src", "hash-2").unwrap();

    for other in [other_col, other_parent, other_source, other_hash] {
        assert_ne!(gen0_a, other);
    }
}

#[test]
fn chunk_id_framing_prevents_boundary_collisions() {
    let a = chunk_doc_id("ab", "", "c", "d", "e").unwrap();
    let b = chunk_doc_id("a", "b", "c", "d", "e").unwrap();
    let c = chunk_doc_id("a", "", "bc", "d", "e").unwrap();
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_ne!(b, c);
}
