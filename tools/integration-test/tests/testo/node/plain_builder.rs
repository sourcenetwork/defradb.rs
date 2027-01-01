//! Of the node builders, only [`integration_test::node_builder`] gives a test
//! node unpinned workers, so a plain one is refused elsewhere in the harness and
//! the conformance tests. A CLI node is started from a config instead, so its
//! type may be named only inside a function that also calls `unpin_workers`.
//! Both checks read the sources as tokens: a path may be split over lines, and
//! a comment or a string names nothing.

use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};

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

fn tokens_of(source: &str) -> TokenStream {
    source.parse().expect("Rust tokens")
}

fn plain_builder_lines(source: &str) -> Vec<usize> {
    let mut lines = Vec::new();
    plain_builders(tokens_of(source), &mut lines);
    lines.sort_unstable();
    lines
}

/// What one scope, a function's body or the file outside any, says about the
/// CLI node.
#[derive(Default)]
struct Scope {
    /// The line of each path to the CLI node's type.
    nodes: Vec<usize>,
    /// Whether it calls `unpin_workers`.
    unpins: bool,
}

/// The tokens after the `::` that `tokens` start with.
fn after_separator(tokens: &[TokenTree]) -> Option<&[TokenTree]> {
    let colon =
        |token: &TokenTree| matches!(token, TokenTree::Punct(punct) if punct.as_char() == ':');
    tokens.get(2..).filter(|_| tokens[..2].iter().all(colon))
}

/// Whether the path or `use` group that follows `commands::` leads to `Node`.
fn leads_to_node(path: &[TokenTree]) -> bool {
    match path {
        [TokenTree::Group(group), ..] => group
            .stream()
            .into_iter()
            .collect::<Vec<_>>()
            .split(|token| matches!(token, TokenTree::Punct(punct) if punct.as_char() == ','))
            .any(leads_to_node),
        [TokenTree::Ident(word), rest @ ..] => {
            word == "Node" || word == "start" && after_separator(rest).is_some_and(leads_to_node)
        }
        _ => false,
    }
}

/// Reads `tokens` into `scope`, and each function body within into a scope of
/// its own, added to `bodies`.
fn read_scope(tokens: TokenStream, scope: &mut Scope, bodies: &mut Vec<Scope>) {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut body_ahead = false;
    for (at, token) in tokens.iter().enumerate() {
        let next = tokens.get(at + 1);
        match token {
            // `fn(..)` is a type, with no body.
            TokenTree::Ident(word) if word == "fn" => {
                body_ahead |= !matches!(next, Some(TokenTree::Group(_)));
            }
            TokenTree::Ident(word) if word == "unpin_workers" => {
                scope.unpins |= matches!(
                    next,
                    Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis
                );
            }
            TokenTree::Ident(word)
                if word == "commands"
                    && after_separator(&tokens[at + 1..]).is_some_and(leads_to_node) =>
            {
                scope.nodes.push(word.span().start().line);
            }
            TokenTree::Punct(punct) if punct.as_char() == ';' => body_ahead = false,
            TokenTree::Group(group) if body_ahead && group.delimiter() == Delimiter::Brace => {
                body_ahead = false;
                let mut body = Scope::default();
                read_scope(group.stream(), &mut body, bodies);
                bodies.push(body);
            }
            TokenTree::Group(group) => read_scope(group.stream(), scope, bodies),
            _ => {}
        }
    }
}

/// How many paths of `source` name the CLI node's type, and the line of each
/// one that is not in a function that calls `unpin_workers`.
fn cli_nodes(source: &str) -> (usize, Vec<usize>) {
    let mut file = Scope::default();
    let mut scopes = Vec::new();
    read_scope(tokens_of(source), &mut file, &mut scopes);
    file.unpins = false;
    scopes.push(file);
    let found = scopes.iter().map(|scope| scope.nodes.len()).sum();
    let mut refused: Vec<usize> = scopes
        .into_iter()
        .filter(|scope| !scope.unpins)
        .flat_map(|scope| scope.nodes)
        .collect();
    refused.sort_unstable();
    (found, refused)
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

/// The workspace name and the text of each Rust file of the scanned folders.
fn sources() -> impl Iterator<Item = (String, String)> {
    let root = integration_test::workspace_root();
    let mut files = Vec::new();
    for dir in SCANNED {
        rust_files(&root.join(dir), &mut files);
    }
    files.sort_unstable();
    files.into_iter().map(move |file| {
        let source = std::fs::read_to_string(&file).expect("read a source file");
        let name = file.strip_prefix(&root).expect("a file of the workspace");
        (name.to_str().expect("a UTF-8 path").to_owned(), source)
    })
}

#[test]
fn test_nodes_are_built_by_the_harness_builder() {
    let mut allowed = 0;
    let mut refused = Vec::new();
    for (name, source) in sources() {
        let lines = plain_builder_lines(&source);
        if lines.is_empty() {
            continue;
        }
        if ALLOWED.contains(&(name.as_str(), lines.len())) {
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
fn cli_nodes_of_the_test_process_are_unpinned() {
    let mut found = 0;
    let mut refused = Vec::new();
    for (name, source) in sources() {
        let (nodes, lines) = cli_nodes(&source);
        found += nodes;
        refused.extend(lines.iter().map(|line| format!("{name}:{line}")));
    }
    assert!(
        refused.is_empty(),
        "name the CLI node by its full path, `cli::commands::Node`, only inside a function that \
         also calls `integration_test::unpin_workers(&mut config)`, or the node pins its workers; \
         a `use` or `type` outside a function is refused too, at:\n{}",
        refused.join("\n")
    );
    assert!(
        found > 0,
        "no CLI node is named in the scanned folders: if its type moved, teach `read_scope` the \
         new path"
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

#[test]
fn the_cli_node_check_wants_the_call_in_the_function_that_starts_the_node() {
    let source = r#"
        // cli::commands::Node::new(config)
        const TEXT: &str = "cli::commands::Node::new(config)";
        async fn unpinned(start: fn() -> u8) -> Result<()> {
            cli::commands::Node::new(config, None, edge).await
        }
        async fn pinned() {
            integration_test::unpin_workers(&mut config);
            spawn(async { cli::commands::Node::new(config, None, edge).await });
        }
        fn only_a_comment() {
            // integration_test::unpin_workers(&mut config);
            ::cli::commands::Node
                ::new(config, None, edge);
        }
        fn only_a_string() {
            log("integration_test::unpin_workers(&mut config)");
            cli::commands::start::Node::new(config, None, edge);
        }
        fn only_an_inner_function() {
            fn inner() {
                unpin_workers(&mut config);
            }
            cli::commands::Node::new(config, None, edge);
        }
    "#;
    assert_eq!(cli_nodes(source), (5, vec![5, 13, 18, 24]));
}

#[test]
fn the_cli_node_check_refuses_an_import() {
    for import in [
        "use cli::commands::Node;",
        "use cli::commands::start::Node as CliNode;",
        "use cli::{commands::{self, Node as CliNode,}, config};",
        "use cli::commands::{start::{self, Node}};",
        "type CliNode = cli::commands::Node;",
    ] {
        let source = format!("{import} fn f() {{ unpin_workers(c); }}");
        assert_eq!(cli_nodes(&source), (1, vec![1]), "{import}");
    }
}

#[test]
fn the_cli_node_check_skips_other_node_types() {
    let source = "use defra_node::Node; use cli::commands::{start::NodeConfig, Nodes}; \
                  fn f() { Node::new(c); defra_node::Node::new(c); start::Node::new(c); \
                  cli::commands::NodeConfig::new(c); }";
    assert_eq!(cli_nodes(source), (0, vec![]));
}
