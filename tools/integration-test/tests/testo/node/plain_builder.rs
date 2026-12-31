//! Of the node builders, only [`integration_test::node_builder`] gives a test
//! node unpinned workers, so a plain one is refused elsewhere in the harness and
//! the conformance tests. The check reads the sources as tokens: a call may be
//! split over lines or written with a path, and a comment or a string is no call.

use std::path::{Path, PathBuf};

use proc_macro2::{TokenStream, TokenTree};

const SCANNED: [&str; 3] = [
    "proofs/tests",
    "tools/integration-test/src",
    "tools/integration-test/tests",
];

/// The files that name a plain builder on purpose, and how many times: the
/// `product_placement` branch, which keeps the product's default, and
/// `node_builder` itself.
const ALLOWED: [(&str, usize); 2] = [
    ("tools/integration-test/src/nodes.rs", 1),
    ("tools/integration-test/src/placement.rs", 1),
];

/// Adds to `lines` the line of each `Node::builder`, `NodeBuilder::default` and
/// `NodeBuilder::new` that `tokens` name.
fn plain_builders(tokens: TokenStream, lines: &mut Vec<usize>) {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    for window in tokens.windows(4) {
        let [TokenTree::Ident(owner), TokenTree::Punct(first), TokenTree::Punct(second), TokenTree::Ident(function)] =
            window
        else {
            continue;
        };
        let plain = (owner == "Node" && function == "builder")
            || (owner == "NodeBuilder" && (function == "default" || function == "new"));
        if plain && first.as_char() == ':' && second.as_char() == ':' {
            lines.push(owner.span().start().line);
        }
    }
    for token in tokens {
        if let TokenTree::Group(group) = token {
            plain_builders(group.stream(), lines);
        }
    }
}

fn plain_builder_lines(source: &str) -> Vec<usize> {
    let mut lines = Vec::new();
    plain_builders(
        source.parse::<TokenStream>().expect("Rust tokens"),
        &mut lines,
    );
    lines.sort_unstable();
    lines
}

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read a source directory") {
        let path = entry.expect("read a directory entry").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

#[test]
fn test_nodes_are_built_by_the_harness_builder() {
    let root = integration_test::workspace_root();
    let mut files = Vec::new();
    for dir in SCANNED {
        rust_files(&root.join(dir), &mut files);
    }
    files.sort_unstable();
    let mut allowed = 0;
    let mut refused = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).expect("read a source file");
        let lines = plain_builder_lines(&source);
        if lines.is_empty() {
            continue;
        }
        let name = file.strip_prefix(&root).expect("a file of the workspace");
        let name = name.to_str().expect("a UTF-8 path");
        if ALLOWED.contains(&(name, lines.len())) {
            allowed += 1;
        } else {
            refused.extend(lines.iter().map(|line| format!("{name}:{line}")));
        }
    }
    assert!(
        refused.is_empty(),
        "use `integration_test::node_builder()`, not a plain node builder, which pins the \
         node's workers, at:\n{}",
        refused.join("\n")
    );
    assert_eq!(
        allowed,
        ALLOWED.len(),
        "ALLOWED names a builder that is gone"
    );
}

#[test]
fn the_builder_check_finds_calls_and_skips_comments_and_strings() {
    let source = r#"
        // Node::builder()
        /* NodeBuilder::new() */
        /// NodeBuilder::default()
        const TEXT: &str = "Node::builder()";
        fn start() {
            defra_node::Node::builder();
            NodeBuilder
                ::default();
            nodes(vec![NodeBuilder::new()]);
            TestNode::builder();
            integration_test::node_builder();
        }
    "#;
    assert_eq!(plain_builder_lines(source), [7, 8, 10]);
}
