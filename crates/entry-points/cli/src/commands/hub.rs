//! `defradb hub`: a pinc hub, which the topics and the KMS key exchange of the
//! nodes naming it in `net.pinc_hubs` run through, and with `--relay` the
//! sessions of nodes that cannot reach each other directly. It admits only
//! the nodes it lists with `--member`, or every node with `--open`. With
//! `--diagnostics` it also serves its counters over HTTP, read-only.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use clap::Args;
use serde::Serialize;
use tracing::{info, warn};

use crate::config::Config;
use crate::error::{Error, Result};

/// Arguments for the hub command.
#[derive(Args, Debug)]
pub struct HubArgs {
    /// The UDP address the hub binds. The address it prints names this one,
    /// so nodes reach it only at an address they can route to. A wildcard
    /// (`0.0.0.0:9172`) prints every interface's address instead.
    #[arg(long, default_value = "127.0.0.1:9172")]
    pub bind: SocketAddr,

    /// An address nodes reach the hub at that is on none of its interfaces
    /// (a public address in front of a NAT), printed first. Repeatable.
    #[arg(long)]
    pub public_addr: Vec<SocketAddr>,

    /// Also run pinc's relay role: nodes naming the hub that cannot reach
    /// each other directly (behind NATs) reach each other through it, by
    /// peer id. Off by default: the hub then carries topics only.
    #[arg(long)]
    pub relay: bool,

    /// A node the hub admits, by peer id (the part of a node's address
    /// before `@`). Repeatable. A hub is closed: it admits only its members,
    /// and with none it admits no one.
    #[arg(long = "member", value_name = "PEER_ID")]
    pub members: Vec<String>,

    /// Admit every node that reaches the hub, as hubs did before members
    /// existed. Cannot be combined with `--member`.
    #[arg(long, conflicts_with = "members")]
    pub open: bool,

    /// Serve the hub's counters as JSON at `GET /api/v1/hub/stats` on this
    /// TCP address (default with no value: `127.0.0.1:9173`). Read-only and
    /// unauthenticated; off by default.
    #[arg(
        long,
        value_name = "ADDR",
        num_args = 0..=1,
        default_missing_value = "127.0.0.1:9173"
    )]
    pub diagnostics: Option<SocketAddr>,

    /// The file holding the hub's 32-byte key, so its peer id survives a
    /// restart. A missing file gets a new key (default: `<rootdir>/hub.key`).
    #[arg(long)]
    pub key_file: Option<PathBuf>,
}

impl HubArgs {
    /// Run the hub until SIGINT or SIGTERM, printing the address nodes name
    /// it by in `net.pinc_hubs`.
    pub async fn execute(&self, config: Config, edge: edge::Edge) -> Result<()> {
        #[cfg(unix)]
        let (mut sigint, mut sigterm) = {
            use nuclei::signal::unix::{signal, SignalKind};
            (
                signal(SignalKind::interrupt()).map_err(|e| Error::Signal(e.to_string()))?,
                signal(SignalKind::terminate()).map_err(|e| Error::Signal(e.to_string()))?,
            )
        };
        let key_file = self
            .key_file
            .clone()
            .unwrap_or_else(|| config.rootdir.join("hub.key"));
        let seed = defra_pinc::load_or_generate_seed(Some(&key_file)).await?;
        let mut hub_config = defra_pinc::HubConfig::new(seed, self.bind);
        hub_config.public_addrs = self.public_addr.clone();
        hub_config.relay = self.relay;
        let members = match self.open {
            true => defra_pinc::PincAllowlistConfig::AcceptAll,
            false => {
                defra_pinc::PincAllowlistConfig::Explicit(self.members.iter().cloned().collect())
            }
        };
        let member_count = defra_pinc::hub_member_count(&members)?.unwrap_or(0);
        hub_config.members = members;
        let refusals = hub_config.refusals.clone();
        let (address, hub) = defra_pinc::spawn_hub(hub_config, edge.clone()).await?;
        let diagnostics = match self.diagnostics {
            Some(bind) => Some(
                self.serve_diagnostics(bind, member_count, refusals, edge)
                    .await?,
            ),
            None => None,
        };
        println!("{address}");
        info!(
            %address,
            relay = self.relay,
            open = self.open,
            members = member_count,
            "pinc hub running"
        );

        #[cfg(unix)]
        nuclei::select! {
            _ = sigint.recv() => info!("Received SIGINT"),
            _ = sigterm.recv() => info!("Received SIGTERM"),
        }
        #[cfg(not(unix))]
        nuclei::signal::ctrl_c()
            .await
            .map_err(|e| Error::Signal(e.to_string()))?;

        drop(diagnostics);
        drop(hub);
        info!("pinc hub stopped");
        Ok(())
    }

    /// Serve [`HubStats`] at [`STATS_ROUTE`] on `bind` until the returned
    /// task is dropped, with `members` distinct members. It logs the address
    /// it bound, and warns when that address is not loopback.
    async fn serve_diagnostics(
        &self,
        bind: SocketAddr,
        members: usize,
        refusals: defra_pinc::HubRefusals,
        edge: edge::Edge,
    ) -> Result<edge::Task<net::Result<()>>> {
        let bind_error = |source| Error::HubDiagnosticsBind {
            address: bind,
            source,
        };
        let listener = nuclei::net::TcpListener::bind(bind)
            .await
            .map_err(bind_error)?;
        let address = listener.get_ref().local_addr().map_err(bind_error)?;
        if !address.ip().is_loopback() {
            warn!(
                %address,
                "the hub serves its diagnostics on an address that is not loopback: \
                 anyone who reaches it reads the peer ids the hub refused"
            );
        }
        let open = self.open;
        let router = Router::new().route(
            STATS_ROUTE,
            get(move || {
                let stats = HubStats {
                    open,
                    members,
                    refusals: refusals.counts(),
                    uncounted_refusals: refusals.uncounted(),
                    max_counted_peers: defra_pinc::MAX_COUNTED_PEERS,
                };
                async move { Json(stats) }
            })
            // `get` answers HEAD too, and axum's own 405 offers it in
            // `Allow`; the route is GET only, for every other method alike.
            .head(get_only)
            .fallback(get_only),
        );
        info!("Providing hub diagnostics at http://{address}{STATS_ROUTE}");
        Ok(edge
            .spawn(net::server::serve(listener, None, router, edge.clone()))
            .within(Duration::MAX))
    }
}

/// Where `--diagnostics` serves [`HubStats`]. Only `GET` is routed; the
/// handler reads no body, and hyper bounds the request head (400 KiB) and
/// the time to send it (30 s).
const STATS_ROUTE: &str = "/api/v1/hub/stats";

/// The answer to every method on [`STATS_ROUTE`] but `GET`.
async fn get_only() -> (StatusCode, [(header::HeaderName, &'static str); 1]) {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")])
}

/// What `GET /api/v1/hub/stats` answers.
#[derive(Serialize)]
struct HubStats {
    /// Whether the hub admits every peer (`--open`).
    open: bool,
    /// How many distinct peers it lists with `--member`.
    members: usize,
    /// How often it refused each peer it does not list, by peer id: once
    /// per admission check, several per refused session.
    refusals: BTreeMap<String, u64>,
    /// Refusals of the peers past `max_counted_peers`, together.
    uncounted_refusals: u64,
    /// How many peers it counts one by one.
    max_counted_peers: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        hub: HubArgs,
    }

    fn diagnostics(args: &[&str]) -> Option<SocketAddr> {
        Wrapper::try_parse_from(std::iter::once("hub").chain(args.iter().copied()))
            .expect("hub arguments")
            .hub
            .diagnostics
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub.diagnostics")]
    fn diagnostics_with_no_value_serve_on_the_default_address() {
        let default = Some(SocketAddr::from(([127, 0, 0, 1], 9173)));
        assert_eq!(diagnostics(&["--diagnostics"]), default);
        assert_eq!(diagnostics(&["--diagnostics", "--relay"]), default);
        assert_eq!(
            diagnostics(&["--diagnostics", "127.0.0.1:0"]),
            Some(SocketAddr::from(([127, 0, 0, 1], 0)))
        );
        assert_eq!(diagnostics(&[]), None);
    }
}
