use super::*;

#[test]
fn signed_docs_in_handles_all_cases() {
    assert!(!signed_docs_in(None), "unset → false");
    assert!(!signed_docs_in(Some("")), "empty → false");
    assert!(signed_docs_in(Some("signed-docs")), "exact → true");
    assert!(signed_docs_in(Some(" signed-docs ")), "padded → true");
    assert!(
        signed_docs_in(Some("signed-docs,foo")),
        "first of list → true"
    );
    assert!(
        signed_docs_in(Some("foo,signed-docs")),
        "second of list → true"
    );
    assert!(
        signed_docs_in(Some("foo, signed-docs ,bar")),
        "padded middle → true"
    );
    assert!(!signed_docs_in(Some("foo")), "other only → false");
    assert!(!signed_docs_in(Some("foo,bar")), "no match → false");
    assert!(
        !signed_docs_in(Some("SIGNED-DOCS")),
        "case-sensitive → false"
    );
}

#[test]
fn node_extra_rust_args_follow_the_cluster_wide_ones_for_that_node_only() {
    let b = TestClusterBuilder::new()
        .with_extra_rust_args(["--a", "1"])
        .with_node_extra_rust_args(2, ["--b", "2"]);
    assert_eq!(b.rust_args_for(0), vec!["--a", "1"]);
    assert_eq!(b.rust_args_for(2), vec!["--a", "1", "--b", "2"]);
    assert_eq!(b.rust_args_for(3), vec!["--a", "1"]);
}

#[test]
fn node_scalar_extra_args_override_cluster_values_without_duplicating_the_flag() {
    let b = TestClusterBuilder::new()
        .with_extra_rust_args(["--max-schema-size", "1024", "--peers", "peer-a"])
        .with_node_extra_rust_args(2, ["--max-body-size", "1", "--max-schema-size", "2048"])
        .with_node_extra_rust_args(2, ["--max-body-size", "2", "--peers", "peer-b"]);

    let mut config = crate::node::NodeConfig::new(
        "n2",
        std::path::PathBuf::from("/tmp/defra-builder-test/data"),
        std::path::PathBuf::from("/tmp/defra-builder-test/logs"),
        "127.0.0.1:9181",
    );
    config.extra_args = b.rust_args_for(2);
    let (_binary, args, _envs) = crate::node::DefraNode::command_parts(
        &crate::node::RustNode::from_binary("/nonexistent/defra"),
        &config,
    );
    let positions: Vec<usize> = args
        .iter()
        .enumerate()
        .filter_map(|(index, arg)| (arg == "--max-schema-size").then_some(index))
        .collect();
    assert_eq!(
        positions.len(),
        1,
        "the scalar flag must occur once: {args:?}"
    );
    assert_eq!(args[positions[0] + 1], "2048");
    let body_sizes: Vec<usize> = args
        .iter()
        .enumerate()
        .filter_map(|(index, arg)| (arg == "--max-body-size").then_some(index))
        .collect();
    assert_eq!(
        body_sizes.len(),
        1,
        "every scalar flag must occur once: {args:?}"
    );
    assert_eq!(args[body_sizes[0] + 1], "2");
    assert_eq!(
        args.iter().filter(|arg| *arg == "--peers").count(),
        2,
        "repeatable flags must be preserved"
    );
}

#[test]
fn no_signing_multiplier_sets_opt_out_flag() {
    let b = TestClusterBuilder::new();
    assert!(!b.signing_multiplier_opt_out, "default is opt-in");

    let b = TestClusterBuilder::new().no_signing_multiplier();
    assert!(b.signing_multiplier_opt_out, "after call, opt-out is true");
}

#[test]
fn signed_docs_multiplier_active_reads_env() {
    // Drop-on-scope-exit guard: restores DEFRA_MULTIPLIERS to its
    // prior value even if a later assertion panics. Without this,
    // a failing assertion would leak the mutated env into sibling
    // tests on the same binary.
    struct RestoreEnv(Option<String>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => unsafe { std::env::set_var("DEFRA_MULTIPLIERS", v) },
                None => unsafe { std::env::remove_var("DEFRA_MULTIPLIERS") },
            }
        }
    }

    let _restore = RestoreEnv(std::env::var("DEFRA_MULTIPLIERS").ok());

    // Safety: this is the only test in the binary that writes the
    // environment, and no other test reads DEFRA_MULTIPLIERS.
    unsafe {
        std::env::remove_var("DEFRA_MULTIPLIERS");
    }
    assert!(!signed_docs_multiplier_active(), "unset → false");

    unsafe {
        std::env::set_var("DEFRA_MULTIPLIERS", "signed-docs");
    }
    assert!(signed_docs_multiplier_active(), "exact → true");

    unsafe {
        std::env::set_var("DEFRA_MULTIPLIERS", "foo,signed-docs,bar");
    }
    assert!(signed_docs_multiplier_active(), "in list → true");

    unsafe {
        std::env::set_var("DEFRA_MULTIPLIERS", "foo");
    }
    assert!(!signed_docs_multiplier_active(), "other only → false");
}
