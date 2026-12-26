use std::borrow::Cow;

#[derive(Debug, thiserror::Error)]
pub enum ScenarioError {
    #[error("{0}")]
    Operation(#[from] OperationFailure),
    #[error(transparent)]
    Node(#[from] defra_node::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Filter(#[from] query::documents::Error),
    #[error("invalid expectation matcher: {0}")]
    Matcher(String),
    /// An answer the action rules out by itself; never the expected error,
    /// whatever its text holds.
    #[error("{0}")]
    Contradicted(String),
    #[error("{0}")]
    Path(String),
    #[error("{0}")]
    Resolve(String),
    #[error("relational expectation exceeded 1000000 matching visits; add discriminating literal fields or explicit ordering")]
    Exhausted,
    #[error("{0}")]
    Process(#[from] crate::process::StartError),
    #[error(transparent)]
    Launcher(#[from] crate::launcher::Error),
    #[error("this test binary: {0}")]
    CrashExecutable(#[source] std::io::Error),
    #[error("start the node's process: {0}")]
    CrashSpawn(#[source] std::io::Error),
    #[error("a node in its own process keeps its data in a directory")]
    CrashDirectory,
    #[error("the node's process said {0:?}, not its URL")]
    CrashUrl(String),
    #[error("the node answered {0:?} to arm")]
    CrashArm(String),
    #[error("the node's process stopped with {0}")]
    CrashStop(std::process::ExitStatus),
    #[error("the node's process ended with {0}, not SIGKILL")]
    CrashNotKilled(std::process::ExitStatus),
    #[error("send {command:?} to the node's process: {source}")]
    CrashSend {
        command: String,
        source: std::io::Error,
    },
    #[error("{0}")]
    Worker(#[from] workers::Error),
    #[error("the node's process said nothing for {0:?}")]
    CrashTimeout(std::time::Duration),
    #[error("the node's process is gone")]
    CrashGone,
    #[error("the node's process exited with {0}")]
    CrashExited(std::process::ExitStatus),
    #[error("missing connections {peers:?}: {reason}")]
    MissingConnections {
        peers: rapidhash::RapidHashSet<String>,
        #[source]
        reason: crate::nodes::EventWaitError,
    },
    #[error("{peer} connected again within {window:?}")]
    Reconnected {
        peer: String,
        window: std::time::Duration,
    },
    #[error("could not watch for reconnections from {peers:?}: {reason}")]
    ReconnectWatch {
        peers: rapidhash::RapidHashSet<String>,
        #[source]
        reason: crate::nodes::EventWaitError,
    },
    #[error("missing disconnections {peers:?}: {reason}")]
    MissingDisconnections {
        peers: rapidhash::RapidHashSet<String>,
        #[source]
        reason: crate::nodes::EventWaitError,
    },
    #[error("no peer list learned from {peers:?}: {reason}")]
    MissingPeerLists {
        peers: Vec<String>,
        #[source]
        reason: crate::nodes::EventWaitError,
    },
    #[error("replay to {peer} did not finish: {reason}")]
    IncompleteReplay {
        peer: String,
        #[source]
        reason: crate::nodes::EventWaitError,
    },
    #[error("the shared Vera node did not start: {0}")]
    VeraStart(#[source] Box<crate::shared_vera::VeraStartError>),
    #[error("the shared Vera node stopped")]
    VeraStopped,
    #[error("Vera worker keyring: {0}")]
    VeraKeyring(#[source] keyring::Error),
    #[error("{0}")]
    VeraStatus(#[from] acp::Error),
    #[error("the node's Vera names no delegation audience")]
    VeraAudience,
    #[error("{0}")]
    VeraSigner(#[from] vera_delegation::Error),
    #[error("{0}")]
    VeraDelegation(#[from] vera_delegation::BearerError),
    #[error("{0}")]
    WasmBuild(#[source] std::sync::Arc<crate::wasm_lens::WasmBuildError>),
    #[error("`defra client query` printed errors but exited zero: {0}")]
    CliQueryExitedZero(serde_json::Value),
    #[error("`defra client query` printed errors but its stderr lacks {expected:?}: {stderr}")]
    CliQueryStderr { expected: String, stderr: String },
    #[error("{0}")]
    PeerIdentity(#[from] ::identity::Error),
    #[error("{0}")]
    PeerNode(#[source] Box<defra_node::Error>),
    #[error("{0}")]
    PeerHttp(#[source] Box<cli::Error>),
    #[error("{0}")]
    PeerTask(#[from] edge::EdgeError),
}

/// An operation's original classification, message and client metadata.
#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct OperationFailure {
    pub kind: super::op::FailureKind,
    pub message: String,
    code: Option<String>,
    outcome: Option<Cow<'static, str>>,
    exit_code: Option<i32>,
}

impl ScenarioError {
    pub fn operation(message: String) -> Self {
        Self::Operation(OperationFailure {
            kind: operation_kind(&message),
            message,
            code: None,
            outcome: None,
            exit_code: None,
        })
    }

    pub fn unsupported<S>(message: S) -> Self
    where
        S: Into<String>,
    {
        Self::Operation(OperationFailure {
            kind: super::op::FailureKind::Unsupported,
            message: message.into(),
            code: None,
            outcome: None,
            exit_code: None,
        })
    }

    /// An operation failure with the stable code its client reported.
    pub fn coded(message: String, code: Option<&str>) -> Self {
        Self::operation(message).with_code(code)
    }

    pub(crate) fn into_coded_node_failure(self) -> Self {
        match self {
            Self::Node(error) => Self::coded(error.to_string(), error.code()),
            error => error,
        }
    }

    pub fn with_code<S>(mut self, code: Option<S>) -> Self
    where
        S: Into<String>,
    {
        if let Self::Operation(failure) = &mut self {
            failure.code = code.map(Into::into);
        }
        self
    }

    pub fn with_outcome(mut self, outcome: Option<defra_core::CommitOutcome>) -> Self {
        if let Self::Operation(failure) = &mut self {
            use defra_core::CommitOutcome;

            failure.outcome = outcome.map(|outcome| {
                Cow::Borrowed(match outcome {
                    CommitOutcome::Committed => "committed",
                    CommitOutcome::NotCommitted => "aborted",
                    CommitOutcome::Indeterminate => "indeterminate",
                })
            });
        }
        self
    }

    pub(crate) fn with_wire_outcome(mut self, outcome: Option<&str>) -> Self {
        if let Self::Operation(failure) = &mut self {
            failure.outcome = outcome.map(|outcome| Cow::Owned(outcome.to_owned()));
        }
        self
    }

    /// A failed CLI run: its stderr, and the outcome its exit status names.
    pub fn cli(failure: crate::clients::CliFailure) -> Self {
        Self::Operation(OperationFailure {
            kind: operation_kind(&failure.stderr),
            message: failure.stderr,
            code: None,
            outcome: match failure.status {
                Some(3) => Some(Cow::Borrowed("aborted")),
                Some(4) => Some(Cow::Borrowed("indeterminate")),
                _ => None,
            },
            exit_code: failure.status,
        })
    }

    fn operation_failure(&self) -> Option<&OperationFailure> {
        match self {
            Self::Operation(failure) => Some(failure),
            _ => None,
        }
    }

    pub fn code(&self) -> Option<&str> {
        self.operation_failure()?.code.as_deref()
    }

    pub fn outcome(&self) -> Option<&str> {
        self.operation_failure()?.outcome.as_deref()
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.operation_failure()?.exit_code
    }

    pub fn failure_kind(&self) -> super::op::FailureKind {
        match self {
            Self::Operation(failure) => failure.kind,
            error => operation_kind(&error.to_string()),
        }
    }
}

pub(super) fn operation_kind(message: &str) -> super::op::FailureKind {
    match message.contains("transaction conflict") {
        true => super::op::FailureKind::TransactionConflict,
        false => super::op::FailureKind::Operation,
    }
}
