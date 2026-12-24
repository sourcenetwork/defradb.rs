use std::path::PathBuf;

use integration_test::launcher::{LaunchedProcess, ProcessSpec};
use tempfile::TempDir;

use super::{generate_identity, release_binary, DefraClient, Error, Result};

pub struct TestClusterBuilder {
    binary: PathBuf,
    rust_nodes: usize,
    local_acp: bool,
    nac: bool,
}

impl TestClusterBuilder {
    fn new() -> Self {
        Self {
            binary: release_binary(),
            rust_nodes: 0,
            local_acp: false,
            nac: false,
        }
    }

    #[must_use]
    pub fn rust_nodes(mut self, nodes: usize) -> Self {
        self.rust_nodes = nodes;
        self
    }

    #[must_use]
    pub fn with_rust_binary(mut self, binary: PathBuf) -> Self {
        self.binary = binary;
        self
    }

    #[must_use]
    pub fn with_acp_local(mut self) -> Self {
        self.local_acp = true;
        self
    }

    #[must_use]
    pub fn with_nac(mut self) -> Self {
        self.nac = true;
        self
    }

    pub async fn build(self) -> Result<TestCluster> {
        assert_eq!(
            self.rust_nodes, 1,
            "the conformance launcher starts one node"
        );
        let root = tempfile::tempdir().map_err(|source| Error::TempDir { source })?;
        let mut spec = ProcessSpec::defradb(&self.binary, root.path());
        if self.local_acp {
            spec.args
                .extend(["--document-acp-type".to_owned(), "local".to_owned()]);
        }
        let startup_identity = if self.nac {
            let identity = generate_identity(&self.binary)?;
            spec.args.extend([
                "--node-acp-enable".to_owned(),
                "--identity".to_owned(),
                identity.private_key_hex.clone(),
            ]);
            Some(identity.private_key_hex)
        } else {
            None
        };
        // Under a document policy every policy revision and block is signed:
        // the node attests a caller whose key it does not hold, so it needs an
        // identity of its own.
        if self.local_acp && startup_identity.is_none() {
            let identity = generate_identity(&self.binary)?;
            spec.args
                .extend(["--identity".to_owned(), identity.private_key_hex]);
        }
        let node = spec.start()?;
        let url = node.url().to_owned();
        Ok(TestCluster {
            _node: node,
            binary: self.binary,
            url,
            startup_identity,
            _root: root,
        })
    }
}

pub struct TestCluster {
    _node: LaunchedProcess,
    binary: PathBuf,
    url: String,
    startup_identity: Option<String>,
    _root: TempDir,
}

impl TestCluster {
    pub fn builder() -> TestClusterBuilder {
        TestClusterBuilder::new()
    }

    pub fn client(&self, index: usize) -> DefraClient {
        assert_eq!(index, 0, "the conformance launcher starts one node");
        DefraClient::new(self.binary.clone(), self.url.clone())
    }

    pub fn api_url(&self, index: usize) -> &str {
        assert_eq!(index, 0, "the conformance launcher starts one node");
        &self.url
    }

    pub fn startup_identity(&self) -> Option<&str> {
        self.startup_identity.as_deref()
    }
}
