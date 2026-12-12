//! Starts the node this binary runs, with the configuration the wizard wrote,
//! and waits for its `/health-check` to answer.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::Duration;

use edge::Edge;
use net::http::tls::Certificate;
use net::http::{Client, StatusCode};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::commands::client::get_url;
use crate::config::Config;
use crate::error::{Error, Result};

use super::BACKEND_ENV;

/// How long the node has to start and answer.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the node has to shut down once interrupted, before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// How the wait for the node ended.
enum Polled {
    Healthy,
    Exited(ExitStatus),
}

pub(super) async fn run(config: &Config, edge: &Edge) -> Result<()> {
    // The certificate `start` will find decides the scheme, as it does for
    // the node itself.
    let mut config = config.clone();
    config.discover_api_certificates();
    config.api.address = concrete(&config.api.address)?;
    let config = &config;
    let client = client(config, edge)?;
    let url = format!("{}/health-check", get_url(config, None));
    // An answer before the node is started comes from something else, which
    // would also answer for the node and keep it from binding the address.
    if client
        .get(&url)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .is_ok()
    {
        return Err(Error::StartDefraDb(format!(
            "something already answers at {url}; stop it, or set another api.address"
        )));
    }

    // The binary that runs the wizard is the installation being checked.
    let binary = std::env::current_exe().map_err(Error::ResolveBinary)?;
    // The wizard stored node-owned keys in the keyring named by config.yaml.
    // An ambient YubiKey backend selects an ACP owner, not those keys, and the
    // child cannot start without the slot start will later require.
    let mut child = Command::new(binary)
        .env_remove(BACKEND_ENV)
        .arg("--rootdir")
        .arg(&config.rootdir)
        .arg("--url")
        .arg(&config.api.address)
        .arg("start")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| Error::StartDefraDb(error.to_string()))?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());

    let mut refused = None;
    let polled = edge
        .timeout(TIMEOUT, poll(&client, &url, &mut child, edge, &mut refused))
        .await;
    stop(&mut child, edge).await;

    let output = collect(stdout) + &collect(stderr);
    let detail = meaningful_error(&output);
    let message = match polled {
        Ok(Polled::Healthy) => return Ok(()),
        Ok(Polled::Exited(status)) => {
            detail.unwrap_or_else(|| format!("the node exited ({status}) without output"))
        }
        Err(_) => {
            let waited = format!("no answer from {url} within {}s", TIMEOUT.as_secs());
            // The node's own error first; else why the last request failed,
            // which says so when the node answers but its certificate is
            // refused.
            match detail.or(refused) {
                Some(detail) => format!("{waited}: {detail}"),
                None => waited,
            }
        }
    };
    Err(Error::StartDefraDb(message))
}

/// `address`, unless its port is 0: the node would then bind a port of the
/// system's choosing that this check cannot know, so a port free now is
/// picked and the node checked is started on it.
pub(crate) fn concrete(address: &str) -> Result<String> {
    let Some((host, "0")) = address.rsplit_once(':') else {
        return Ok(address.to_owned());
    };
    let port = std::net::TcpListener::bind(address)
        .and_then(|listener| listener.local_addr())
        .map_err(|error| {
            Error::StartDefraDb(format!("cannot find a free port at {address}: {error}"))
        })?
        .port();
    Ok(format!("{host}:{port}"))
}

/// A client for the node the wizard set up. Over TLS it trusts the
/// certificates in the node's own certificate file besides the system's
/// roots, so a self-signed certificate is accepted.
fn client(config: &Config, edge: &Edge) -> Result<Client> {
    let mut builder = Client::builder(edge.clone()).no_proxy();
    if config.api.tls_enabled() {
        for certificate in certificates(Path::new(&config.api.pubkey_path))? {
            builder = builder.add_root_certificate(certificate);
        }
    }
    builder.build().map_err(|error| {
        Error::StartDefraDb(format!(
            "cannot trust the API certificate {}: {}",
            config.api.pubkey_path,
            chain(&error)
        ))
    })
}

/// Every certificate in the PEM file at `path`: a self-signed one, or a
/// server certificate followed by the chain that issued it.
fn certificates(path: &Path) -> Result<Vec<Certificate>> {
    let unreadable = |reason: &dyn std::fmt::Display| {
        Error::StartDefraDb(format!(
            "cannot read the API certificate {}: {reason}",
            path.display()
        ))
    };
    let pem = fs::read(path).map_err(|error| unreadable(&error))?;
    let certificates = CertificateDer::pem_slice_iter(&pem)
        .map(|der| {
            let der = der.map_err(|error| unreadable(&error))?;
            Certificate::from_der(&der).map_err(|error| unreadable(&error))
        })
        .collect::<Result<Vec<_>>>()?;
    if certificates.is_empty() {
        return Err(unreadable(&"it holds no PEM certificate"));
    }
    Ok(certificates)
}

/// `error` and every error under it, the outermost first.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        // A wrapper often repeats its cause's message; say it once.
        if !text.contains(&cause_text) {
            text = format!("{text}: {cause_text}");
        }
        source = cause.source();
    }
    text
}

/// Waits until the node answers 200 or exits, keeping in `refused` why the
/// last request got no answer.
async fn poll(
    client: &Client,
    url: &str,
    child: &mut Child,
    edge: &Edge,
    refused: &mut Option<String>,
) -> Polled {
    loop {
        if let Some(status) = exited(child) {
            return Polled::Exited(status);
        }
        match client.get(url).timeout(REQUEST_TIMEOUT).send().await {
            Ok(response) if response.status() == StatusCode::OK && exited(child).is_none() => {
                return Polled::Healthy;
            }
            Ok(response) => *refused = Some(format!("it answered {}", response.status())),
            Err(error) => *refused = Some(chain(&error)),
        }
        edge.sleep(POLL_INTERVAL).await;
    }
}

/// How the node exited, or `None` while it runs.
fn exited(child: &mut Child) -> Option<ExitStatus> {
    child.try_wait().ok().flatten()
}

fn running(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(None))
}

async fn stop(child: &mut Child, edge: &Edge) {
    if !running(child) {
        return;
    }
    interrupt(child);
    let exited = edge
        .timeout(STOP_GRACE, async {
            while running(child) {
                edge.sleep(POLL_INTERVAL).await;
            }
        })
        .await;
    if exited.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
}

#[cfg(unix)]
fn interrupt(child: &mut Child) {
    let Ok(pid) = libc::pid_t::try_from(child.id()) else {
        let _ = child.kill();
        return;
    };
    // SAFETY: `kill` only sends a signal, to our own child, which is not
    // reaped yet, so its pid cannot name another process.
    unsafe {
        libc::kill(pid, libc::SIGINT);
    }
}

#[cfg(not(unix))]
fn interrupt(child: &mut Child) {
    let _ = child.kill();
}

/// Reads a pipe to its end on a thread of its own, so the node never stalls
/// on a full pipe.
fn drain<R>(pipe: Option<R>) -> JoinHandle<Vec<u8>>
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    })
}

fn collect(reader: JoinHandle<Vec<u8>>) -> String {
    String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned()
}

/// The last line of `output` that reads as an error, or all of it; `None`
/// when the node printed nothing.
pub(crate) fn meaningful_error(output: &str) -> Option<String> {
    let output = output.trim();
    if output.is_empty() {
        return None;
    }
    for line in output.lines().rev().map(str::trim) {
        if let Some(message) = line.strip_prefix("Error:") {
            return Some(message.trim().to_owned());
        }
        if line.to_lowercase().contains("error") {
            return Some(line.to_owned());
        }
    }
    Some(output.to_owned())
}

#[cfg(test)]
#[path = "../../../tests/wizard/health_check.rs"]
mod tests;
