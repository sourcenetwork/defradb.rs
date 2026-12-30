//! `defradb wizard`: sets up a DefraDB installation step by step.
//!
//! It writes `config.yaml`, chooses where the keys are kept, makes sure the
//! file keyring has its secret, adds or generates the node's keys (keeping
//! those already stored, if the user says so), and can start the node once to
//! check that it answers. It exits successfully only when setup completes.

mod config_file;
mod effects;
mod env_file;
pub(crate) mod flow;
mod graph;
mod health_check;
mod keys;
mod render;
pub(super) mod replace_file;
pub(crate) mod step;
mod terminal;
pub(crate) mod widget;

use std::path::{Path, PathBuf};

use clap::Args;
use edge::Edge;

use self::effects::Setup;
use self::flow::{answer, check, settle, Answers, Effects, Outcome, Stop};
use self::graph::step;
use self::step::{BackendOverride, Labels, Step, StepId, Storage, Task};
use self::terminal::{Input, Terminal};
use self::widget::{Response, Widget};
use crate::config::{Config, KeyringBackend};
use crate::error::{Error, Result};

/// Arguments for the wizard command
#[derive(Args, Debug)]
pub struct WizardArgs {}

impl WizardArgs {
    pub async fn execute(self, config: Config, edge: Edge) -> Result<()> {
        let labels = labels(&config)?;
        let mut setup = Setup::new(config, edge);
        let mut terminal = Terminal::open()?;
        run(&mut terminal, &mut setup, &labels).await
    }
}

fn labels(config: &Config) -> Result<Labels> {
    let secret = Path::new(&config.secret_file);
    let secret = if secret.is_absolute() {
        secret.to_path_buf()
    } else {
        std::env::current_dir()?.join(secret)
    };
    let secret_dir = secret.parent().map(PathBuf::from).unwrap_or_default();
    let config_path = config.rootdir.join("config.yaml");
    Ok(Labels {
        config_exists: config_path.exists(),
        config_path: config_path.display().to_string(),
        keyring_path: config.keyring_path().display().to_string(),
        secret_path: secret.display().to_string(),
        secret_dir: secret_dir.display().to_string(),
        backend_override: backend_override(),
        systemd_creds_configured: config.keyring.backend == KeyringBackend::SystemdCreds
            && systemd_creds_supported(),
        secret_exported_empty: std::env::var_os(keyring::KEYRING_SECRET_ENV)
            .is_some_and(|secret| secret.is_empty()),
    })
}

/// What `DEFRA_KEYRING_BACKEND` chooses for operational keys, if it is set.
fn backend_override() -> Option<BackendOverride> {
    let value = std::env::var(BACKEND_ENV).ok()?;
    Some(backend_for(&value))
}

pub(crate) fn backend_for(value: &str) -> BackendOverride {
    let storage = match value.parse::<KeyringBackend>() {
        Ok(KeyringBackend::File) => Some(Storage::File),
        Ok(KeyringBackend::System) => Some(Storage::System),
        Ok(KeyringBackend::SystemdCreds) if systemd_creds_supported() => {
            Some(Storage::SystemdCreds)
        }
        // A YubiKey owns node ACP. Node-owned keys remain in the file keyring.
        Ok(KeyringBackend::YubiKey) => Some(Storage::File),
        Ok(KeyringBackend::SystemdCreds) | Err(_) => None,
    };
    BackendOverride {
        value: value.to_owned(),
        storage,
    }
}

/// Whether `start` can open a systemd-creds keyring here: on Linux only.
fn systemd_creds_supported() -> bool {
    cfg!(target_os = "linux")
}

pub(super) const BACKEND_ENV: &str = "DEFRA_KEYRING_BACKEND";

/// Why setup stopped short, from the last screen the user answered.
fn incomplete(last: Option<StepId>, labels: &Labels) -> Error {
    let unsupported = labels
        .backend_override
        .as_ref()
        .filter(|over| over.storage.is_none());
    let reason = match (last, unsupported) {
        (Some(StepId::ExitMissingSecret), _) => "DEFRA_KEYRING_SECRET is not set".to_owned(),
        (Some(StepId::KeyringStorage), Some(over)) => format!(
            "{BACKEND_ENV}={} chooses a keyring the wizard does not set up",
            over.value
        ),
        _ => "the wizard was quit".to_owned(),
    };
    Error::SetupIncomplete(reason)
}

async fn run<E>(terminal: &mut Terminal, effects: &mut E, labels: &Labels) -> Result<()>
where
    E: Effects,
{
    let mut answers = Answers::default();
    let mut at = Some(StepId::Start);
    let mut last = None;
    loop {
        let stop = settle(at, &mut answers, labels, effects, |task| {
            if task == Task::HealthCheck {
                let width = terminal.width();
                let _ = terminal.draw(&render::working("Performing health check...", width));
            }
        })
        .await;
        let id = match stop {
            Stop::Screen(id) => id,
            Stop::Done if last == Some(StepId::SetupComplete) => return Ok(()),
            Stop::Done => return Err(incomplete(last, labels)),
            Stop::Failed(error) => {
                let width = terminal.width();
                show(terminal, &render::error(&error.to_string(), width)).await?;
                return Err(error);
            }
        };
        let current = step(id, labels, &answers);
        let Some(widget) = Widget::for_step(&current) else {
            return Err(incomplete(last, labels));
        };
        let Some(outcome) = ask(terminal, id, &current, widget, &answers).await? else {
            return Err(incomplete(None, labels));
        };
        last = Some(id);
        at = answer(id, &outcome, &mut answers, labels);
    }
}

/// Shows `current` until it is answered with a value it accepts; `None` when
/// the user quits.
async fn ask(
    terminal: &mut Terminal,
    id: StepId,
    current: &Step,
    mut widget: Widget,
    answers: &Answers,
) -> Result<Option<Outcome>> {
    let mut rejected = None;
    loop {
        let width = terminal.width();
        let rows = terminal.rows();
        terminal.draw(&render::screen_within(
            current,
            &widget,
            rejected.as_deref(),
            width,
            rows,
        ))?;
        match next_response(terminal, &mut widget).await? {
            Some(Response::Pending) => {}
            Some(Response::Done(outcome)) => match check(id, &outcome, answers) {
                Ok(()) => return Ok(Some(outcome)),
                Err(reason) => rejected = Some(reason),
            },
            Some(Response::Quit) | None => return Ok(None),
        }
    }
}

/// Shows a fixed `frame` until it is dismissed.
async fn show(terminal: &mut Terminal, frame: &str) -> Result<()> {
    let mut widget = Widget::Text;
    loop {
        terminal.draw(frame)?;
        match next_response(terminal, &mut widget).await? {
            Some(Response::Pending) => {}
            _ => return Ok(()),
        }
    }
}

/// What the next key does to `widget`; `Pending` on a resize, `None` once
/// input has ended.
async fn next_response(terminal: &mut Terminal, widget: &mut Widget) -> Result<Option<Response>> {
    Ok(match terminal.next().await? {
        Some(Input::Key(key)) => Some(widget.handle(key)),
        Some(Input::Redraw) => Some(Response::Pending),
        None => None,
    })
}
