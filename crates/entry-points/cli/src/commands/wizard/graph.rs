//! Which step each step is, and where it leads.

use super::flow::Answers;
use super::health_check::TIMEOUT;
use super::step::{BackendOverride, Condition, KeyKind, Labels, Step, StepId, Storage, Task};

fn text(text: impl Into<String>, next: StepId) -> Step {
    Step::Text {
        text: text.into(),
        next: Some(next),
    }
}

fn last_text(text: impl Into<String>) -> Step {
    Step::Text {
        text: text.into(),
        next: None,
    }
}

fn yes_no(prompt: impl Into<String>, yes: Option<StepId>, no: Option<StepId>) -> Step {
    choice(prompt, &["Yes", "No"], vec![yes, no])
}

fn choice(prompt: impl Into<String>, choices: &[&str], next: Vec<Option<StepId>>) -> Step {
    Step::Choice {
        prompt: prompt.into(),
        warning: None,
        choices: choices.iter().map(|choice| (*choice).to_owned()).collect(),
        next,
    }
}

/// An input for a secret: the keyring secret or a private key.
fn secret_input(prompt: impl Into<String>, placeholder: &str, next: StepId) -> Step {
    Step::Input {
        prompt: prompt.into(),
        placeholder: placeholder.to_owned(),
        masked: true,
        next: Some(next),
    }
}

/// The storage screen when `DEFRA_KEYRING_BACKEND` chooses the keyring for
/// every start: a different choice here would put the keys where start never
/// looks, so the only choices are that keyring or quitting.
fn overridden_storage(over: &BackendOverride, labels: &Labels) -> Step {
    let set = format!(
        "DEFRA_KEYRING_BACKEND={} is set in this environment, and chooses the keyring \
         every time defradb starts, whatever config.yaml says.",
        over.value
    );
    let (name, next) = match over.storage {
        Some(Storage::File) => (
            format!("the filesystem keyring ({})", labels.keyring_path),
            StepId::UseFileKeyring,
        ),
        Some(Storage::System) => ("the OS keychain".to_owned(), StepId::UseSystemKeyring),
        Some(Storage::SystemdCreds) => (
            format!("the systemd-creds keyring ({})", labels.keyring_path),
            StepId::UseSystemdCredsKeyring,
        ),
        None => {
            return last_text(format!(
                "{set}\n\nThe wizard does not set up that keyring. \
                 Unset DEFRA_KEYRING_BACKEND and run the wizard again."
            ))
        }
    };
    Step::Choice {
        prompt: format!(
            "{set}\n\nThe keys will be stored in {name}. To use another keyring, quit, \
             unset DEFRA_KEYRING_BACKEND, and run the wizard again."
        ),
        warning: None,
        choices: vec![format!("Use {name}"), "Quit".to_owned()],
        next: vec![Some(next), None],
    }
}

/// Where the keys go, when the environment does not choose. The systemd-creds
/// keyring is offered too when config.yaml already chooses it.
fn storage_choice(labels: &Labels) -> Step {
    let mut choices = vec![
        format!("Filesystem ({})", labels.keyring_path),
        "OS (KeyChain)".to_owned(),
    ];
    let mut next = vec![Some(StepId::UseFileKeyring), Some(StepId::UseSystemKeyring)];
    if labels.systemd_creds_configured {
        choices.push(format!("systemd-creds ({})", labels.keyring_path));
        next.push(Some(StepId::UseSystemdCredsKeyring));
    }
    Step::Choice {
        prompt: "DefraDB protects the storage and transmission of data with a keypair that\n\
                 will be generated now. You have the choice of where to store these generated keys.\n\n\
                 Where do you want to store your keypair?"
            .to_owned(),
        warning: None,
        choices,
        next,
    }
}

fn task(task: Task, next: StepId) -> Step {
    Step::Task {
        task,
        next: Some(next),
    }
}

fn branch(condition: Condition, when_true: StepId, when_false: StepId) -> Step {
    Step::Branch {
        condition,
        when_true: Some(when_true),
        when_false: Some(when_false),
    }
}

/// `kinds` as a sentence: "the peer key and the encryption key".
fn listed(kinds: &[KeyKind]) -> String {
    let names: Vec<String> = kinds
        .iter()
        .map(|kind| format!("the {}", kind.label()))
        .collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What replacing the stored keys would lose.
fn replacement_warning(present: &[KeyKind]) -> Option<String> {
    let mut lines = Vec::new();
    if present.contains(&KeyKind::Identity) {
        lines.push("Replacing the identity key gives this node a new identity.");
    }
    if present.contains(&KeyKind::Encryption) || present.contains(&KeyKind::SearchableEncryption) {
        lines.push(
            "Replacing an encryption key makes all data encrypted with it unreadable, for good.",
        );
    }
    (!lines.is_empty()).then(|| format!("WARNING: {}", lines.join(" ")))
}

fn existing_keys(answers: &Answers) -> Step {
    use StepId::*;

    let stored = &answers.stored;
    let warning = replacement_warning(&stored.present);
    if !stored.readable {
        Step::Choice {
            prompt: format!(
                "This keyring already holds {}, written with a different DEFRA_KEYRING_SECRET: \
                 this one cannot decrypt them. To keep them, quit and run the wizard again with \
                 the secret they were written with.\n\nWhat do you want to do?",
                listed(&stored.present)
            ),
            warning,
            choices: vec!["Replace them".to_owned(), "Quit".to_owned()],
            next: vec![Some(QueryAddingKeys), None],
        }
    } else if !stored.malformed.is_empty() {
        Step::Choice {
            prompt: format!(
                "This keyring already holds {}, but defradb start cannot use {}: it is not a \
                 valid key of its kind.\n\nWhat do you want to do?",
                listed(&stored.present),
                listed(&stored.malformed)
            ),
            warning,
            choices: vec!["Replace them".to_owned(), "Quit".to_owned()],
            next: vec![Some(QueryAddingKeys), None],
        }
    } else {
        Step::Choice {
            prompt: format!(
                "This keyring already holds {}.\n\nWhat do you want to do?",
                listed(&stored.present)
            ),
            warning,
            choices: vec![
                "Keep them, and set up only the keys that are missing".to_owned(),
                "Replace them".to_owned(),
                "Quit".to_owned(),
            ],
            next: vec![Some(AllKeysStored), Some(QueryAddingKeys), None],
        }
    }
}

fn select_key_types(answers: &Answers) -> Step {
    let mut prompt = if answers.kept(KeyKind::Identity) {
        "The existing identity key is kept. You may have this wizard generate the following \
         additional key types:"
    } else {
        "An identity key will be generated. Additionally, you may have this wizard generate the \
         following additional key types:"
    }
    .to_owned();
    if !answers.stored.readable {
        prompt.push_str(
            "\n\nA stored key this DEFRA_KEYRING_SECRET cannot read is removed if not generated \
             again.",
        );
    }
    if !answers.stored.malformed.is_empty() {
        prompt.push_str(
            "\n\nA stored key defradb start cannot use is removed if not generated again.",
        );
    }
    Step::Toggle {
        prompt,
        choices: answers
            .offered_keys()
            .into_iter()
            .map(|kind| kind.title().to_owned())
            .collect(),
        next: Some(StepId::GenerateSelectedKeys),
    }
}

/// The step `id` is, given the configuration and what was answered so far.
pub(crate) fn step(id: StepId, labels: &Labels, answers: &Answers) -> Step {
    use StepId::*;

    match id {
        Start => yes_no(
            "You are about to run the DefraDB setup wizard. Do you wish to continue?",
            Some(ConfigNotice),
            None,
        ),
        ConfigNotice if labels.config_exists => text(
            format!(
                "The config.yaml file at {} already exists, and will be kept.",
                labels.config_path
            ),
            KeyringStorage,
        ),
        ConfigNotice => text(
            format!(
                "A config.yaml file will be generated at {}.",
                labels.config_path
            ),
            WriteConfig,
        ),
        WriteConfig => task(Task::WriteConfig, ConfigWritten),
        ConfigWritten => text(
            "The config.yaml file was generated successfully.",
            KeyringStorage,
        ),
        KeyringStorage => match &labels.backend_override {
            Some(over) => overridden_storage(over, labels),
            None => storage_choice(labels),
        },
        UseFileKeyring => task(Task::UseKeyring(Storage::File), SecretCheck),
        UseSystemKeyring => task(Task::UseKeyring(Storage::System), InspectKeyring),
        UseSystemdCredsKeyring => task(Task::UseKeyring(Storage::SystemdCreds), InspectKeyring),
        SecretCheck => branch(Condition::SecretSet, InspectKeyring, QueryWritingSecret),
        QueryWritingSecret => yes_no(
            format!(
                "To proceed, the DEFRA_KEYRING_SECRET environment variable must first be set.\n\n\
                 Do you wish to write it to {} now?",
                labels.secret_path
            ),
            Some(SecretInput),
            Some(ExitMissingSecret),
        ),
        SecretInput => secret_input(
            "Please enter the DEFRA_KEYRING_SECRET value:",
            "my-secret-password",
            WriteSecret,
        ),
        WriteSecret => task(Task::WriteSecret, SecretWritten),
        SecretWritten => {
            let mut written = format!(
                "DEFRA_KEYRING_SECRET was set in {}.\n\n\
                 defradb reads it from there when started in {}, or with --secret-file {}.",
                labels.secret_path, labels.secret_dir, labels.secret_path
            );
            if labels.secret_exported_empty {
                written.push_str(
                    "\n\nDEFRA_KEYRING_SECRET is exported empty in this shell, and an exported \
                     value wins over the file: run `unset DEFRA_KEYRING_SECRET` before starting \
                     defradb here.",
                );
            }
            text(written, SecretCheck)
        }
        ExitMissingSecret => last_text(
            "Environment variable DEFRA_KEYRING_SECRET must be set to continue.\n\n\
             Please set the environment variable first and run the wizard again.\n\n\
             To set the environment variable, you can use the command: \
             export DEFRA_KEYRING_SECRET=my-secret-password\n\n\
             To run the wizard again you can use the command: defradb wizard",
        ),
        InspectKeyring => task(Task::InspectKeyring, AnyKeyStored),
        AnyKeyStored => branch(Condition::AnyKeyStored, ExistingKeys, QueryAddingKeys),
        ExistingKeys => existing_keys(answers),
        AllKeysStored => branch(Condition::AllKeysKept, AllKeysKept, QueryAddingKeys),
        AllKeysKept => text(
            "The keyring already holds every key, and they were kept.",
            SaveKeyring,
        ),
        QueryAddingKeys => yes_no(
            "Do you want to add any existing keys into the keyring?",
            Some(IdentityKeyKept),
            Some(AnyKeyToOffer),
        ),
        IdentityKeyKept => branch(
            Condition::Kept(KeyKind::Identity),
            PeerKeyKept,
            QueryAddingIdentityKey,
        ),
        QueryAddingIdentityKey => choice(
            "An identity key is required to be added or generated.\n\
             Do you want to add an existing identity key into the keyring?",
            &[
                "Yes, add an existing identity key",
                "No, generate a new identity key",
            ],
            vec![Some(IdentityKeyType), Some(GenerateIdentityKey)],
        ),
        IdentityKeyType => choice(
            "What type of identity key do you want to add?",
            &["Ed25519", "Secp256k1", "Secp256r1"],
            vec![Some(IdentityKeyInput); 3],
        ),
        IdentityKeyInput => secret_input(
            "Please enter the identity key you want to add:",
            "",
            AddIdentityKey,
        ),
        AddIdentityKey => task(Task::AddIdentityKey, IdentityKeyAdded),
        IdentityKeyAdded => text("Identity key added.", PeerKeyKept),
        GenerateIdentityKey => task(
            Task::GenerateKey(KeyKind::Identity),
            IdentityKeyGenerated,
        ),
        IdentityKeyGenerated => text("Identity key generated successfully.", PeerKeyKept),
        PeerKeyKept => branch(
            Condition::Kept(KeyKind::Peer),
            EncryptionKeyKept,
            QueryAddingPeerKey,
        ),
        QueryAddingPeerKey => yes_no(
            "Do you want to add an existing peer key into the keyring?",
            Some(PeerKeyInput),
            Some(GeneratePeerKey),
        ),
        PeerKeyInput => secret_input(
            "Please enter the peer key you want to add:",
            "",
            AddPeerKey,
        ),
        AddPeerKey => task(Task::AddKey(KeyKind::Peer), PeerKeyAdded),
        PeerKeyAdded => text("Peer key added.", EncryptionKeyKept),
        GeneratePeerKey => task(Task::GenerateKey(KeyKind::Peer), PeerKeyGenerated),
        PeerKeyGenerated => text("Peer key generated successfully.", EncryptionKeyKept),
        EncryptionKeyKept => branch(
            Condition::Kept(KeyKind::Encryption),
            SearchableKeyKept,
            QueryAddingEncryptionKey,
        ),
        QueryAddingEncryptionKey => yes_no(
            "Do you want to add an existing encryption key into the keyring?",
            Some(EncryptionKeyInput),
            Some(GenerateEncryptionKey),
        ),
        EncryptionKeyInput => secret_input(
            "Please enter the encryption key you want to add:",
            "",
            AddEncryptionKey,
        ),
        AddEncryptionKey => task(Task::AddKey(KeyKind::Encryption), EncryptionKeyAdded),
        EncryptionKeyAdded => text("Encryption key added.", SearchableKeyKept),
        GenerateEncryptionKey => task(
            Task::GenerateKey(KeyKind::Encryption),
            EncryptionKeyGenerated,
        ),
        EncryptionKeyGenerated => {
            text("Encryption key generated successfully.", SearchableKeyKept)
        }
        SearchableKeyKept => branch(
            Condition::Kept(KeyKind::SearchableEncryption),
            KeysStored,
            QueryAddingSearchableKey,
        ),
        QueryAddingSearchableKey => yes_no(
            "Do you want to add an existing searchable encryption key into the keyring?",
            Some(SearchableKeyInput),
            Some(GenerateSearchableKey),
        ),
        SearchableKeyInput => secret_input(
            "Please enter the searchable encryption key you want to add:",
            "",
            AddSearchableKey,
        ),
        AddSearchableKey => task(
            Task::AddKey(KeyKind::SearchableEncryption),
            SearchableKeyAdded,
        ),
        SearchableKeyAdded => text("Searchable encryption key added.", KeysStored),
        GenerateSearchableKey => task(
            Task::GenerateKey(KeyKind::SearchableEncryption),
            SearchableKeyGenerated,
        ),
        SearchableKeyGenerated => text(
            "Searchable encryption key generated successfully.",
            KeysStored,
        ),
        AnyKeyToOffer => branch(
            Condition::AnyKeyToOffer,
            SelectKeyTypes,
            GenerateSelectedKeys,
        ),
        SelectKeyTypes => select_key_types(answers),
        GenerateSelectedKeys => task(Task::GenerateSelectedKeys, KeysStored),
        KeysStored => branch(
            Condition::FileStorage,
            KeyringFilesWritten,
            SystemKeysWritten,
        ),
        KeyringFilesWritten => text(
            "Keyring file(s) generated successfully.",
            SaveKeyring,
        ),
        SystemKeysWritten => text(
            "Key(s) generated in system keyring successfully.",
            SaveKeyring,
        ),
        // Only now, with the keys in the chosen keyring, does config.yaml
        // point at it: quitting or failing earlier leaves start finding the
        // keys it found before.
        SaveKeyring => task(Task::SaveKeyring, QueryHealthCheck),
        QueryHealthCheck => yes_no(
            "Do you want to test that DefraDB is configured correctly by performing a health check?",
            Some(HealthCheckNotice),
            Some(SetupComplete),
        ),
        HealthCheckNotice => text(
            format!(
                "A health check will be performed. This may take up to {} seconds to complete.",
                TIMEOUT.as_secs()
            ),
            HealthCheck,
        ),
        HealthCheck => task(Task::HealthCheck, HealthCheckPassed),
        HealthCheckPassed => text("DefraDB is configured and ready for use.", SetupComplete),
        SetupComplete => last_text("Setup is complete."),
    }
}
