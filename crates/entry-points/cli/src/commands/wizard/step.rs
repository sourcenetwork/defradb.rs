//! The kinds of step the wizard is made of; `graph` says how they connect.
//!
//! Each step is a screen the user answers, a task that runs without a screen,
//! or a branch on the state the earlier steps left behind.

/// One step of the wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StepId {
    Start,
    ConfigNotice,
    WriteConfig,
    ConfigWritten,
    KeyringStorage,
    UseFileKeyring,
    UseSystemKeyring,
    UseSystemdCredsKeyring,
    SecretCheck,
    QueryWritingSecret,
    SecretInput,
    WriteSecret,
    SecretWritten,
    ExitMissingSecret,
    InspectKeyring,
    AnyKeyStored,
    ExistingKeys,
    AllKeysStored,
    AllKeysKept,
    QueryAddingKeys,
    IdentityKeyKept,
    QueryAddingIdentityKey,
    IdentityKeyType,
    IdentityKeyInput,
    AddIdentityKey,
    IdentityKeyAdded,
    GenerateIdentityKey,
    IdentityKeyGenerated,
    PeerKeyKept,
    QueryAddingPeerKey,
    PeerKeyInput,
    AddPeerKey,
    PeerKeyAdded,
    GeneratePeerKey,
    PeerKeyGenerated,
    EncryptionKeyKept,
    QueryAddingEncryptionKey,
    EncryptionKeyInput,
    AddEncryptionKey,
    EncryptionKeyAdded,
    GenerateEncryptionKey,
    EncryptionKeyGenerated,
    SearchableKeyKept,
    QueryAddingSearchableKey,
    SearchableKeyInput,
    AddSearchableKey,
    SearchableKeyAdded,
    GenerateSearchableKey,
    SearchableKeyGenerated,
    AnyKeyToOffer,
    SelectKeyTypes,
    GenerateSelectedKeys,
    KeysStored,
    KeyringFilesWritten,
    SystemKeysWritten,
    SaveKeyring,
    QueryHealthCheck,
    HealthCheckNotice,
    HealthCheck,
    HealthCheckPassed,
    SetupComplete,
}

/// Work a step does without a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Task {
    WriteConfig,
    /// Uses `Storage` for the rest of this run; config.yaml is not changed.
    UseKeyring(Storage),
    /// Writes the keyring chosen to config.yaml, once the keys are in it.
    SaveKeyring,
    WriteSecret,
    InspectKeyring,
    AddIdentityKey,
    AddKey(KeyKind),
    GenerateKey(KeyKind),
    GenerateSelectedKeys,
    HealthCheck,
}

/// Where the keys are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Storage {
    File,
    System,
    /// `.cred` files sealed by `systemd-creds`, in the keyring directory
    /// (Linux only).
    SystemdCreds,
}

/// The keys the wizard sets up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyKind {
    Identity,
    Peer,
    Encryption,
    SearchableEncryption,
}

impl KeyKind {
    pub(crate) const ALL: [KeyKind; 4] = [
        KeyKind::Identity,
        KeyKind::Peer,
        KeyKind::Encryption,
        KeyKind::SearchableEncryption,
    ];

    /// The keys besides the identity key, in the order the wizard offers them.
    pub(crate) const OPTIONAL: [KeyKind; 3] = [
        KeyKind::Peer,
        KeyKind::Encryption,
        KeyKind::SearchableEncryption,
    ];

    /// How the screens name the key.
    pub(crate) fn label(self) -> &'static str {
        match self {
            KeyKind::Identity => "identity key",
            KeyKind::Peer => "peer key",
            KeyKind::Encryption => "encryption key",
            KeyKind::SearchableEncryption => "searchable encryption key",
        }
    }

    /// How the key-type toggles name the key.
    pub(crate) fn title(self) -> &'static str {
        match self {
            KeyKind::Identity => "Identity Key",
            KeyKind::Peer => "Peer Key",
            KeyKind::Encryption => "Encryption Key",
            KeyKind::SearchableEncryption => "Searchable Encryption Key",
        }
    }
}

/// What the keyring holds under one name, from best to worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Held {
    /// A key `start` loads.
    Usable,
    /// A key this keyring reads, but `start` refuses: not a key of its kind.
    Malformed,
    /// A key this keyring cannot read: a file keyring's key written with
    /// another secret.
    Unreadable,
}

/// The keys the keyring already held when the wizard looked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StoredKeys {
    pub present: Vec<KeyKind>,
    /// Whether every present key could be read: a file keyring's keys written
    /// with another secret cannot.
    pub readable: bool,
    /// The present keys that could be read but that `start` refuses.
    pub malformed: Vec<KeyKind>,
}

impl StoredKeys {
    /// Whether `start` can use every present key, so they may be kept.
    pub(crate) fn usable(&self) -> bool {
        self.readable && self.malformed.is_empty()
    }
}

/// A question a branch asks of the state the earlier steps left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Condition {
    /// `DEFRA_KEYRING_SECRET` is set and not empty, after the secret file is read.
    SecretSet,
    /// The keyring chosen keeps its keys as files in the keyring directory:
    /// the file keyring or systemd-creds.
    FileStorage,
    /// The keyring held at least one of the wizard's keys.
    AnyKeyStored,
    /// The user keeps the stored keys, and the keyring held all of them.
    AllKeysKept,
    /// The user keeps the stored keys, and the keyring held this one.
    Kept(KeyKind),
    /// At least one optional key is not kept, so there is one to offer.
    AnyKeyToOffer,
}

/// What a step is and where it leads. `None` ends the wizard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Text {
        text: String,
        next: Option<StepId>,
    },
    Choice {
        prompt: String,
        /// Shown in red under the prompt.
        warning: Option<String>,
        choices: Vec<String>,
        next: Vec<Option<StepId>>,
    },
    Toggle {
        prompt: String,
        choices: Vec<String>,
        next: Option<StepId>,
    },
    Input {
        prompt: String,
        placeholder: String,
        /// Draws each entered character as a mask, so the value never reaches
        /// the terminal, a viewer or a recording.
        masked: bool,
        next: Option<StepId>,
    },
    Task {
        task: Task,
        next: Option<StepId>,
    },
    Branch {
        condition: Condition,
        when_true: Option<StepId>,
        when_false: Option<StepId>,
    },
}

/// What the screens show that depends on the configuration.
#[derive(Debug, Clone)]
pub(crate) struct Labels {
    pub config_path: String,
    /// Whether `config.yaml` was there before the wizard ran; it is kept.
    pub config_exists: bool,
    pub keyring_path: String,
    /// The secret file, as an absolute path.
    pub secret_path: String,
    /// The directory a relative secret file is read from.
    pub secret_dir: String,
    /// The keyring `DEFRA_KEYRING_BACKEND` chooses, which every start uses
    /// whatever config.yaml says.
    pub backend_override: Option<BackendOverride>,
    /// Whether config.yaml chooses the systemd-creds keyring and this system
    /// has it, so the storage screen offers it.
    pub systemd_creds_configured: bool,
    /// Whether `DEFRA_KEYRING_SECRET` is exported empty: an exported value
    /// wins over the secret file, so start would use the empty one.
    pub secret_exported_empty: bool,
}

/// A keyring backend the environment chooses for every start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackendOverride {
    /// The variable's value, as set.
    pub value: String,
    /// The keyring the wizard sets up for operational keys, or `None` for one
    /// it cannot set up.
    pub storage: Option<Storage>,
}
