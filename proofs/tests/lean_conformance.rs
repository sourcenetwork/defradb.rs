//! Lean axis: assert the Lean-generated contract still matches the live
//! Rust types. A drift in either side fails here. No binary needed.

use conformance::lean_contract::{load_contract, ContractSnapshot};

/// The Lean drift-check builds the contract via `lake`. Environments without a
/// Lean toolchain (default CI `cargo test --workspace`) can't run it, so skip
/// gracefully there; it still runs wherever `lake` is installed (local dev,
/// `proofs/verify-all.sh`, a Lean-equipped job). `DEFRA_REQUIRE_LAKE=1`, which
/// the Lean Conformance job sets, makes a missing `lake` a failure.
fn lake_available() -> bool {
    let available = std::process::Command::new("lake")
        .current_dir(conformance::lean_contract::lean_dir())
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    assert!(
        available || std::env::var("DEFRA_REQUIRE_LAKE").as_deref() != Ok("1"),
        "DEFRA_REQUIRE_LAKE=1 and lake is not runnable"
    );
    available
}

/// Mirrors `crates/building-blocks/crdt/src/field/mod.rs` `enum MergeResult`. If a variant is
/// added/renamed there, update this list and `Conformance.lean` together — the
/// assertion is what forces that.
const MERGE_RESULT_VARIANTS: &[&str] = &["Applied", "RejectedLowerPriority", "RejectedTieBreak"];

/// Mirrors `crates/building-blocks/zanzibar/src/expression/mod.rs` `enum RelationExpression`.
const RELATION_EXPRESSION_VARIANTS: &[&str] = &[
    "This",
    "ComputedUserset",
    "TupleToUserset",
    "FixedTargetUserset",
    "Union",
    "Intersection",
    "Difference",
];

#[test]
fn lean_merge_result_vocab_matches_rust() {
    if !lake_available() {
        eprintln!("skipping lean_merge_result_vocab_matches_rust: `lake` (Lean) not on PATH");
        return;
    }
    let snapshot: ContractSnapshot =
        load_contract().unwrap_or_else(|error| panic!("load Lean conformance contract: {error}"));
    let vocab = snapshot
        .vocab("MergeResult")
        .expect("MergeResult vocabulary present in Lean contract");
    assert_eq!(
        vocab.values, MERGE_RESULT_VARIANTS,
        "Lean MergeResult vocabulary drifted from Rust crdt::MergeResult variants"
    );
}

#[test]
fn lean_relation_expression_vocab_matches_rust() {
    if !lake_available() {
        eprintln!(
            "skipping lean_relation_expression_vocab_matches_rust: `lake` (Lean) not on PATH"
        );
        return;
    }
    let snapshot: ContractSnapshot =
        load_contract().unwrap_or_else(|error| panic!("load Lean conformance contract: {error}"));
    let vocab = snapshot
        .vocab("RelationExpression")
        .expect("RelationExpression vocabulary present in Lean contract");
    assert_eq!(
        vocab.values, RELATION_EXPRESSION_VARIANTS,
        "Lean RelationExpression vocabulary drifted from Rust zanzibar::RelationExpression variants"
    );
}

/// `proofs/lean/Arbitration/Constants.lean` `contract`: the estimators'
/// constants, whose side conditions the Lean proofs check on exactly these
/// values. Each string is formatted from the live Rust constant.
fn arbitration_constants() -> Vec<String> {
    use p2p::sync::arbitration::*;
    let millis = |duration: std::time::Duration| duration.as_millis();
    let table: Vec<String> = WEIGHT_TABLE.iter().map(u64::to_string).collect();
    vec![
        format!("VALUE_BITS={VALUE_BITS}"),
        format!("TIME_BITS={TIME_BITS}"),
        format!("WEIGHT_ONE={WEIGHT_ONE}"),
        format!("PROVIDER_HALF_LIFE_MS={}", millis(PROVIDER_HALF_LIFE)),
        format!("ROOT_SHIFT={ROOT_SHIFT}"),
        format!("OCCUPANCY_SHIFT={OCCUPANCY_SHIFT}"),
        format!("OCCUPANCY_TICK_MS={}", millis(OCCUPANCY_TICK)),
        format!("TIE_BUCKET_MS={}", millis(TIE_BUCKET)),
        format!("BACKOFF_FLOOR_MS={}", millis(BACKOFF_FLOOR)),
        format!("LATENCY_UNIT_MICROS={LATENCY_UNIT_MICROS}"),
        format!("SCALE_PPM={SCALE_PPM}"),
        format!("USEFUL_FLOOR_PPM={USEFUL_FLOOR_PPM}"),
        format!("WEIGHT_TABLE={}", table.join(",")),
    ]
}

#[test]
fn lean_arbitration_constants_match_rust() {
    if !lake_available() {
        eprintln!("skipping lean_arbitration_constants_match_rust: `lake` (Lean) not on PATH");
        return;
    }
    let snapshot: ContractSnapshot =
        load_contract().unwrap_or_else(|error| panic!("load Lean conformance contract: {error}"));
    let vocab = snapshot
        .vocab("ArbitrationConstants")
        .expect("ArbitrationConstants vocabulary present in Lean contract");
    assert_eq!(
        vocab.values,
        arbitration_constants(),
        "Lean Arbitration constants drifted from p2p::sync::arbitration"
    );
}

/// `proofs/lean/UniqueRefusal.lean` `contract`: each refusal a lost unique
/// race can get, with its message and code, then the kind each commit mode's
/// loser gets. The unique kind's code is the one the live mapping attaches;
/// an explicit commit's refusal is its message alone.
fn unique_refusal_contract() -> Vec<String> {
    use query::error::QueryError;
    use query::executor::{QueryResponseError, TXN_CONFLICT_MESSAGE};
    let unique = storage::corekv::UNIQUE_CONSTRAINT_VIOLATION_MESSAGE;
    let refused = QueryResponseError::from_query_error(QueryError::UniqueViolation(unique.into()));
    vec![
        format!("TxnConflict|{TXN_CONFLICT_MESSAGE}|"),
        format!(
            "UniqueViolation|{}|{}",
            refused.message,
            refused.code().unwrap_or_default()
        ),
        "Explicit->TxnConflict".to_owned(),
        "Autocommit->UniqueViolation".to_owned(),
    ]
}

#[test]
fn lean_refusal_vocab_matches_rust() {
    if !lake_available() {
        eprintln!("skipping lean_refusal_vocab_matches_rust: `lake` (Lean) not on PATH");
        return;
    }
    let snapshot: ContractSnapshot =
        load_contract().unwrap_or_else(|error| panic!("load Lean conformance contract: {error}"));
    let vocab = snapshot
        .vocab("UniqueRefusal")
        .expect("UniqueRefusal vocabulary present in Lean contract");
    assert_eq!(
        vocab.values,
        unique_refusal_contract(),
        "Lean UniqueRefusal drifted from query's refusal messages and codes"
    );
}
