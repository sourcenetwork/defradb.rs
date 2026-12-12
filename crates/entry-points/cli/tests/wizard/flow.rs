use crypto::Key as _;
use futures::executor::block_on;
use identity::IdentityKeyType;

use crate::commands::wizard::backend_for;
use crate::commands::wizard::flow::{answer, check, settle, Answers, Effects, Stop};
use crate::commands::wizard::graph::step;
use crate::commands::wizard::step::{
    BackendOverride, KeyKind, Labels, Step, StepId, Storage, StoredKeys, Task,
};
use crate::commands::wizard::widget::{Key, Response, Widget};
use crate::error::{Error, Result};

struct Fake {
    tasks: Vec<Task>,
    secret: bool,
    stored: StoredKeys,
    fail: Option<Task>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            tasks: Vec::new(),
            secret: false,
            stored: StoredKeys {
                present: Vec::new(),
                readable: true,
                malformed: Vec::new(),
            },
            fail: None,
        }
    }
}

impl Fake {
    fn holding(present: &[KeyKind], readable: bool) -> Self {
        Self {
            secret: true,
            stored: StoredKeys {
                present: present.to_vec(),
                readable,
                malformed: Vec::new(),
            },
            ..Self::default()
        }
    }
}

impl Effects for Fake {
    async fn run(&mut self, task: Task, _answers: &Answers) -> Result<()> {
        self.tasks.push(task);
        if self.fail == Some(task) {
            return Err(Error::StartDefraDb("node exited".into()));
        }
        if task == Task::WriteSecret {
            self.secret = true;
        }
        Ok(())
    }

    fn stored_keys(&mut self) -> Result<StoredKeys> {
        self.tasks.push(Task::InspectKeyring);
        Ok(self.stored.clone())
    }

    fn secret_set(&mut self) -> bool {
        self.secret
    }
}

#[derive(Debug, PartialEq, Eq)]
enum End {
    Done,
    Quit,
    Failed(String),
    OutOfKeys(StepId),
}

struct Run {
    screens: Vec<StepId>,
    answers: Answers,
    rejected: Vec<String>,
    end: End,
}

impl Run {
    /// Whether the run ended the way a completed setup does.
    fn completed(&self) -> bool {
        self.end == End::Done && self.screens.last() == Some(&StepId::SetupComplete)
    }
}

fn labels() -> Labels {
    Labels {
        config_path: "/root/config.yaml".into(),
        config_exists: false,
        keyring_path: "/root/keys".into(),
        secret_path: "/work/.env".into(),
        secret_dir: "/work".into(),
        backend_override: None,
        systemd_creds_configured: false,
        secret_exported_empty: false,
    }
}

fn drive(fake: &mut Fake, keys: &[Key]) -> Run {
    drive_with(fake, keys, &labels())
}

fn drive_with(fake: &mut Fake, keys: &[Key], labels: &Labels) -> Run {
    let mut keys = keys.iter().cloned();
    let mut run = Run {
        screens: Vec::new(),
        answers: Answers::default(),
        rejected: Vec::new(),
        end: End::Done,
    };
    let mut at = Some(StepId::Start);
    loop {
        let id = match block_on(settle(at, &mut run.answers, labels, fake, |_| {})) {
            Stop::Screen(id) => id,
            Stop::Done => return run,
            Stop::Failed(error) => {
                run.end = End::Failed(error.to_string());
                return run;
            }
        };
        run.screens.push(id);
        let current = step(id, labels, &run.answers);
        let mut widget = Widget::for_step(&current).expect("a screen step has a widget");
        let outcome = loop {
            let Some(key) = keys.next() else {
                run.end = End::OutOfKeys(id);
                return run;
            };
            match widget.handle(key) {
                Response::Pending => {}
                Response::Quit => {
                    run.end = End::Quit;
                    return run;
                }
                Response::Done(outcome) => match check(id, &outcome, &run.answers) {
                    Ok(()) => break outcome,
                    Err(reason) => run.rejected.push(reason),
                },
            }
        };
        at = answer(id, &outcome, &mut run.answers, labels);
    }
}

const ENTER: Key = Key::Enter;
const DOWN: Key = Key::Down;
const SPACE: Key = Key::Char(' ');

fn typed(text: &str) -> Vec<Key> {
    text.chars().map(Key::Char).chain([Key::Enter]).collect()
}

/// Start and both config screens.
fn through_config() -> Vec<Key> {
    vec![ENTER, ENTER, ENTER]
}

/// Start, both config screens, the file keyring (its secret already set).
fn through_file_keyring() -> Vec<Key> {
    vec![ENTER, ENTER, ENTER, ENTER]
}

/// Answers "No" to the health check, then dismisses "Setup is complete."
fn finish() -> Vec<Key> {
    vec![DOWN, ENTER, ENTER]
}

fn hex_of(kind: KeyKind) -> String {
    match kind {
        KeyKind::Identity => hex::encode(crypto::generate_secp256r1().unwrap().raw()),
        KeyKind::Peer => hex::encode(crypto::generate_ed25519().unwrap().raw()),
        KeyKind::Encryption | KeyKind::SearchableEncryption => hex::encode([7u8; 32]),
    }
}

#[test]
fn declining_at_the_start_does_nothing_and_does_not_complete() {
    let mut fake = Fake::default();
    let run = drive(&mut fake, &[DOWN, ENTER]);

    assert_eq!(run.end, End::Done);
    assert!(!run.completed());
    assert!(fake.tasks.is_empty());
}

#[test]
fn ctrl_c_quits_on_any_screen() {
    let mut fake = Fake::default();
    let mut keys = through_config();
    keys.push(Key::Interrupt);
    let run = drive(&mut fake, &keys);

    assert_eq!(run.end, End::Quit);
    assert_eq!(run.screens.last(), Some(&StepId::KeyringStorage));
    assert_eq!(fake.tasks, vec![Task::WriteConfig]);
}

#[test]
fn generating_into_an_empty_file_keyring_completes() {
    let mut fake = Fake::holding(&[], true);
    let mut keys = through_file_keyring();
    // No existing keys to add; peer and encryption keys toggled on.
    keys.extend([DOWN, ENTER, SPACE, DOWN, SPACE, ENTER]);
    keys.push(ENTER);
    keys.extend(finish());
    let run = drive(&mut fake, &keys);

    assert!(run.completed());
    assert_eq!(
        fake.tasks,
        vec![
            Task::WriteConfig,
            Task::UseKeyring(Storage::File),
            Task::InspectKeyring,
            Task::GenerateSelectedKeys,
            Task::SaveKeyring,
        ]
    );
    assert_eq!(
        run.answers.selected_keys,
        vec![KeyKind::Peer, KeyKind::Encryption]
    );
    assert!(!run.screens.contains(&StepId::ExistingKeys));
    assert!(run.screens.contains(&StepId::KeyringFilesWritten));
}

#[test]
fn declining_to_add_a_key_generates_it_and_the_system_keyring_is_reported() {
    let mut fake = Fake::default();
    let mut keys = through_config();
    // OS keychain; add keys; add an existing Secp256r1 identity key.
    keys.extend([DOWN, ENTER, ENTER, ENTER, DOWN, DOWN, ENTER]);
    let identity = hex_of(KeyKind::Identity);
    keys.extend(typed(&identity));
    keys.push(ENTER);
    // Decline adding the peer, encryption and searchable encryption keys.
    for _ in 0..3 {
        keys.extend([DOWN, ENTER, ENTER]);
    }
    keys.push(ENTER);
    keys.extend(finish());
    let run = drive(&mut fake, &keys);

    assert!(run.completed());
    assert_eq!(
        fake.tasks,
        vec![
            Task::WriteConfig,
            Task::UseKeyring(Storage::System),
            Task::InspectKeyring,
            Task::AddIdentityKey,
            Task::GenerateKey(KeyKind::Peer),
            Task::GenerateKey(KeyKind::Encryption),
            Task::GenerateKey(KeyKind::SearchableEncryption),
            Task::SaveKeyring,
        ]
    );
    assert_eq!(
        run.answers.identity_key_type,
        Some(IdentityKeyType::Secp256r1)
    );
    assert_eq!(run.answers.identity_key.as_deref(), Some(identity.as_str()));
    assert!(run.screens.contains(&StepId::SystemKeysWritten));
    assert!(!run.screens.contains(&StepId::KeyringFilesWritten));
}

#[test]
fn a_pasted_key_that_is_not_valid_is_asked_for_again() {
    let mut fake = Fake::holding(&[], true);
    let mut keys = through_file_keyring();
    // Add keys; generate the identity; add a peer key.
    keys.extend([ENTER, DOWN, ENTER, ENTER, ENTER]);
    keys.extend(typed("zz"));
    // What was typed stays in the field: clear it and type one byte.
    keys.extend([Key::Backspace, Key::Backspace]);
    keys.extend(typed("ab"));
    keys.extend([Key::Home, Key::Delete, Key::Delete]);
    keys.push(Key::Paste(hex_of(KeyKind::Peer)));
    keys.push(ENTER);
    let run = drive(&mut fake, &keys);

    assert_eq!(
        run.rejected[0],
        "invalid hex key: not a hex character at position 0"
    );
    assert_eq!(
        run.rejected[1],
        "invalid Ed25519 key length: 1 bytes, expected 64"
    );
    assert_eq!(run.rejected.len(), 2);
    assert_eq!(run.end, End::OutOfKeys(StepId::PeerKeyAdded));
    assert_eq!(fake.tasks.last(), Some(&Task::AddKey(KeyKind::Peer)));
}

#[test]
fn an_empty_secret_is_asked_for_again() {
    let mut fake = Fake::default();
    let mut keys = through_config();
    keys.extend([ENTER, ENTER, ENTER]);
    keys.extend(typed("s3cret"));
    keys.push(ENTER);
    let run = drive(&mut fake, &keys);

    assert_eq!(
        run.rejected,
        vec!["the secret must not be empty".to_owned()]
    );
    assert_eq!(run.answers.secret.as_deref(), Some("s3cret"));
    assert_eq!(run.end, End::OutOfKeys(StepId::QueryAddingKeys));
    assert_eq!(fake.tasks.last(), Some(&Task::InspectKeyring));
}

#[test]
fn a_missing_secret_can_be_declined_and_does_not_complete() {
    let mut fake = Fake::default();
    let mut keys = through_config();
    keys.extend([ENTER, DOWN, ENTER, ENTER]);
    let run = drive(&mut fake, &keys);

    assert_eq!(run.end, End::Done);
    assert!(!run.completed());
    assert_eq!(run.screens.last(), Some(&StepId::ExitMissingSecret));
}

#[test]
fn stored_keys_are_listed_with_a_warning() {
    let answers = Answers {
        stored: StoredKeys {
            present: vec![KeyKind::Identity, KeyKind::Encryption],
            readable: true,
            malformed: Vec::new(),
        },
        ..Answers::default()
    };
    let Step::Choice {
        prompt,
        warning,
        choices,
        ..
    } = step(StepId::ExistingKeys, &labels(), &answers)
    else {
        panic!("the existing keys step is a choice");
    };

    assert!(prompt.contains("already holds the identity key and the encryption key"));
    let warning = warning.expect("a warning");
    assert!(warning.contains("new identity"), "{warning}");
    assert!(warning.contains("unreadable"), "{warning}");
    assert_eq!(choices.len(), 3);
}

#[test]
fn kept_keys_are_not_asked_about_again() {
    let mut fake = Fake::holding(&[KeyKind::Identity, KeyKind::Peer], true);
    let mut keys = through_file_keyring();
    // Keep them; add keys; add an encryption key; decline the searchable one.
    keys.extend([ENTER, ENTER, ENTER]);
    keys.extend(typed(&hex_of(KeyKind::Encryption)));
    keys.push(ENTER);
    keys.extend([DOWN, ENTER, ENTER]);
    keys.push(ENTER);
    keys.extend(finish());
    let run = drive(&mut fake, &keys);

    assert!(run.completed());
    assert!(run.answers.keep_existing);
    assert!(!run.screens.contains(&StepId::QueryAddingIdentityKey));
    assert!(!run.screens.contains(&StepId::QueryAddingPeerKey));
    assert_eq!(
        &fake.tasks[3..],
        &[
            Task::AddKey(KeyKind::Encryption),
            Task::GenerateKey(KeyKind::SearchableEncryption),
            Task::SaveKeyring,
        ]
    );
}

#[test]
fn kept_keys_are_not_offered_for_generation() {
    let mut fake = Fake::holding(&[KeyKind::Identity, KeyKind::Peer], true);
    let mut keys = through_file_keyring();
    keys.extend([ENTER, DOWN, ENTER]);
    let run = drive(&mut fake, &keys);

    assert_eq!(run.end, End::OutOfKeys(StepId::SelectKeyTypes));
    let Step::Toggle {
        prompt, choices, ..
    } = step(StepId::SelectKeyTypes, &labels(), &run.answers)
    else {
        panic!("the key types step is a toggle");
    };
    assert!(prompt.starts_with("The existing identity key is kept."));
    assert_eq!(choices, vec!["Encryption Key", "Searchable Encryption Key"]);

    let mut keys2 = through_file_keyring();
    keys2.extend([ENTER, DOWN, ENTER, SPACE, ENTER]);
    let mut fake2 = Fake::holding(&[KeyKind::Identity, KeyKind::Peer], true);
    let run2 = drive(&mut fake2, &keys2);
    assert_eq!(run2.answers.selected_keys, vec![KeyKind::Encryption]);
    assert!(run2.answers.kept(KeyKind::Identity));
}

#[test]
fn keeping_every_key_goes_straight_to_the_health_check() {
    let mut fake = Fake::holding(&KeyKind::ALL, true);
    let mut keys = through_file_keyring();
    keys.extend([ENTER, ENTER]);
    keys.extend(finish());
    let run = drive(&mut fake, &keys);

    assert!(run.completed());
    assert!(run.screens.contains(&StepId::AllKeysKept));
    assert_eq!(fake.tasks.last(), Some(&Task::SaveKeyring));
}

#[test]
fn replacing_stored_keys_asks_about_every_key() {
    let mut fake = Fake::holding(&KeyKind::ALL, true);
    let mut keys = through_file_keyring();
    keys.extend([DOWN, ENTER, DOWN, ENTER, ENTER]);
    let run = drive(&mut fake, &keys);

    assert!(!run.answers.keep_existing);
    assert_eq!(run.end, End::OutOfKeys(StepId::KeyringFilesWritten));
    assert_eq!(fake.tasks.last(), Some(&Task::GenerateSelectedKeys));
}

#[test]
fn quitting_at_the_stored_keys_does_not_complete() {
    let mut fake = Fake::holding(&[KeyKind::Encryption], true);
    let mut keys = through_file_keyring();
    keys.extend([DOWN, DOWN, ENTER]);
    let run = drive(&mut fake, &keys);

    assert_eq!(run.end, End::Done);
    assert!(!run.completed());
    assert_eq!(run.screens.last(), Some(&StepId::ExistingKeys));
}

#[test]
fn unreadable_keys_can_only_be_replaced() {
    let mut fake = Fake::holding(&[KeyKind::Peer], false);
    let mut keys = through_file_keyring();
    keys.push(ENTER);
    let run = drive(&mut fake, &keys);

    let Step::Choice {
        prompt, choices, ..
    } = step(StepId::ExistingKeys, &labels(), &run.answers)
    else {
        panic!("the existing keys step is a choice");
    };
    assert!(prompt.contains("cannot decrypt them"), "{prompt}");
    assert_eq!(choices, vec!["Replace them", "Quit"]);
    assert!(!run.answers.keep_existing);
    assert_eq!(run.end, End::OutOfKeys(StepId::QueryAddingKeys));
}

#[test]
fn a_failed_task_ends_the_wizard_with_its_error() {
    let mut fake = Fake {
        secret: true,
        fail: Some(Task::HealthCheck),
        ..Fake::default()
    };
    let mut keys = through_file_keyring();
    keys.extend([DOWN, ENTER, ENTER, ENTER, ENTER, ENTER]);
    let run = drive(&mut fake, &keys);

    assert_eq!(
        run.end,
        End::Failed("failed to start defradb: node exited".into())
    );
    assert_eq!(run.screens.last(), Some(&StepId::HealthCheckNotice));
}

#[test]
fn the_screens_name_the_keyring_and_secret_paths() {
    let answers = Answers::default();
    let Step::Choice { choices, .. } = step(StepId::KeyringStorage, &labels(), &answers) else {
        panic!("the storage step is a choice");
    };
    assert_eq!(choices[0], "Filesystem (/root/keys)");

    let Step::Text { text, .. } = step(StepId::SecretWritten, &labels(), &answers) else {
        panic!("the secret confirmation is text");
    };
    assert!(text.starts_with("DEFRA_KEYRING_SECRET was set in /work/.env."));
    assert!(text.contains("started in /work, or with --secret-file /work/.env"));
}

#[test]
fn an_existing_config_is_kept_and_not_written() {
    let labels = Labels {
        config_exists: true,
        ..labels()
    };
    let mut fake = Fake::holding(&[], true);
    let run = drive_with(&mut fake, &[ENTER, ENTER], &labels);

    let Step::Text { text, .. } = step(StepId::ConfigNotice, &labels, &run.answers) else {
        panic!("the config notice is text");
    };
    assert_eq!(
        text,
        "The config.yaml file at /root/config.yaml already exists, and will be kept."
    );
    assert!(!run.screens.contains(&StepId::ConfigWritten));
    assert!(!fake.tasks.contains(&Task::WriteConfig));
    assert_eq!(run.end, End::OutOfKeys(StepId::KeyringStorage));
}

#[test]
fn the_chosen_keyring_is_saved_only_once_its_keys_are_stored() {
    let mut fake = Fake::holding(&[], true);
    let mut keys = through_config();
    // The OS keychain, then quit before any key is stored.
    keys.extend([DOWN, ENTER, Key::Interrupt]);
    let run = drive(&mut fake, &keys);

    assert_eq!(run.end, End::Quit);
    assert!(fake.tasks.contains(&Task::UseKeyring(Storage::System)));
    assert!(!fake.tasks.contains(&Task::SaveKeyring));
}

#[test]
fn a_failed_key_task_does_not_save_the_chosen_keyring() {
    let mut fake = Fake::holding(&[], true);
    fake.fail = Some(Task::GenerateSelectedKeys);
    let mut keys = through_file_keyring();
    keys.extend([DOWN, ENTER, ENTER]);
    let run = drive(&mut fake, &keys);

    assert!(matches!(run.end, End::Failed(_)));
    assert!(!fake.tasks.contains(&Task::SaveKeyring));
}

fn overridden(value: &str, storage: Option<Storage>) -> Labels {
    Labels {
        backend_override: Some(BackendOverride {
            value: value.into(),
            storage,
        }),
        ..labels()
    }
}

#[test]
fn a_backend_set_in_the_environment_is_the_only_keyring_offered() {
    let labels = overridden("system", Some(Storage::System));
    let Step::Choice {
        prompt, choices, ..
    } = step(StepId::KeyringStorage, &labels, &Answers::default())
    else {
        panic!("the storage screen is a choice");
    };
    assert!(
        prompt.starts_with("DEFRA_KEYRING_BACKEND=system is set"),
        "{prompt}"
    );
    assert_eq!(choices, vec!["Use the OS keychain", "Quit"]);

    let mut fake = Fake::holding(&[], true);
    let mut keys = through_config();
    keys.push(ENTER);
    let run = drive_with(&mut fake, &keys, &labels);

    assert_eq!(fake.tasks[1], Task::UseKeyring(Storage::System));
    assert_eq!(run.answers.storage, Some(Storage::System));
}

#[test]
fn yubikey_backend_stores_operational_keys_in_the_file_keyring() {
    let backend_override = backend_for("yubikey");
    assert_eq!(backend_override.storage, Some(Storage::File));
    let labels = Labels {
        backend_override: Some(backend_override),
        ..labels()
    };
    let Step::Choice { choices, .. } = step(StepId::KeyringStorage, &labels, &Answers::default())
    else {
        panic!("the storage screen is a choice");
    };
    assert_eq!(
        choices,
        vec![
            format!("Use the filesystem keyring ({})", labels.keyring_path),
            "Quit".to_owned(),
        ]
    );

    let mut fake = Fake::holding(&[], true);
    let mut keys = through_config();
    keys.push(ENTER);
    let run = drive_with(&mut fake, &keys, &labels);

    assert_eq!(fake.tasks[1], Task::UseKeyring(Storage::File));
    assert_eq!(run.answers.storage, Some(Storage::File));
}

#[test]
fn quitting_at_an_overridden_backend_does_not_complete() {
    let labels = overridden("file", Some(Storage::File));
    let mut fake = Fake::holding(&[], true);
    let mut keys = through_config();
    keys.extend([DOWN, ENTER]);
    let run = drive_with(&mut fake, &keys, &labels);

    assert_eq!(run.end, End::Done);
    assert!(!run.completed());
    assert_eq!(fake.tasks, vec![Task::WriteConfig]);
}

#[test]
fn a_backend_the_wizard_cannot_set_up_ends_it() {
    let labels = overridden("not-a-backend", None);
    let Step::Text { text, next } = step(StepId::KeyringStorage, &labels, &Answers::default())
    else {
        panic!("the storage screen says why it stops");
    };
    assert!(text.contains("does not set up that keyring"), "{text}");
    assert_eq!(next, None);
}

#[test]
fn replacing_unreadable_keys_says_unselected_ones_are_removed() {
    let mut fake = Fake::holding(&[KeyKind::Identity, KeyKind::Peer], false);
    let mut keys = through_file_keyring();
    keys.extend([ENTER, DOWN, ENTER]);
    let run = drive(&mut fake, &keys);

    assert_eq!(run.end, End::OutOfKeys(StepId::SelectKeyTypes));
    let Step::Toggle { prompt, .. } = step(StepId::SelectKeyTypes, &labels(), &run.answers) else {
        panic!("the key types step is a toggle");
    };
    assert!(prompt.contains("cannot read is removed if not generated again"));
    assert!(run.answers.replaces(KeyKind::Peer));
}

#[test]
fn an_empty_exported_secret_is_named_once_the_file_is_written() {
    let shown = |secret_exported_empty| {
        let labels = Labels {
            secret_exported_empty,
            ..labels()
        };
        match step(StepId::SecretWritten, &labels, &Answers::default()) {
            Step::Text { text, .. } => text,
            _ => panic!("the secret-written step is text"),
        }
    };
    assert!(shown(true).contains("run `unset DEFRA_KEYRING_SECRET`"));
    assert!(!shown(false).contains("unset"));
}

#[test]
fn systemd_creds_set_in_the_environment_is_set_up_without_a_secret() {
    let labels = overridden("systemd-creds", Some(Storage::SystemdCreds));
    let Step::Choice { choices, .. } = step(StepId::KeyringStorage, &labels, &Answers::default())
    else {
        panic!("the storage screen is a choice");
    };
    assert_eq!(
        choices,
        vec!["Use the systemd-creds keyring (/root/keys)", "Quit"]
    );

    let mut fake = Fake::default();
    let mut keys = through_config();
    // The systemd-creds keyring, no existing keys to add, every key type.
    keys.extend([ENTER, DOWN, ENTER, ENTER, ENTER]);
    keys.extend(finish());
    let run = drive_with(&mut fake, &keys, &labels);

    assert!(run.completed(), "{:?}", run.end);
    assert!(!run.screens.contains(&StepId::QueryWritingSecret));
    assert!(run.screens.contains(&StepId::KeyringFilesWritten));
    assert!(fake
        .tasks
        .contains(&Task::UseKeyring(Storage::SystemdCreds)));
    assert!(fake.tasks.contains(&Task::SaveKeyring));
}

#[test]
fn systemd_creds_chosen_in_config_is_offered() {
    let offered = |systemd_creds_configured| {
        let labels = Labels {
            systemd_creds_configured,
            ..labels()
        };
        match step(StepId::KeyringStorage, &labels, &Answers::default()) {
            Step::Choice { choices, next, .. } => (choices, next),
            _ => panic!("the storage screen is a choice"),
        }
    };
    let (choices, next) = offered(true);
    assert_eq!(choices[2], "systemd-creds (/root/keys)");
    assert_eq!(next[2], Some(StepId::UseSystemdCredsKeyring));
    assert_eq!(offered(false).0.len(), 2);
}

#[test]
fn malformed_keys_can_only_be_replaced() {
    let answers = Answers {
        stored: StoredKeys {
            present: vec![KeyKind::Identity, KeyKind::Peer],
            readable: true,
            malformed: vec![KeyKind::Peer],
        },
        ..Answers::default()
    };
    let Step::Choice {
        prompt, choices, ..
    } = step(StepId::ExistingKeys, &labels(), &answers)
    else {
        panic!("the existing-keys screen is a choice");
    };
    assert!(
        prompt.contains("defradb start cannot use the peer key"),
        "{prompt}"
    );
    assert_eq!(choices, vec!["Replace them", "Quit"]);

    let mut recorded = answers.clone();
    answer(
        StepId::ExistingKeys,
        &crate::commands::wizard::flow::Outcome::Choice(0),
        &mut recorded,
        &labels(),
    );
    assert!(!recorded.keep_existing);
    assert!(recorded.replaces(KeyKind::Peer));
}
