//! `defradb hub`: a pinc hub, which the topics and the KMS key exchange of the
//! nodes naming it in `net.pinc_hubs` run through, and with `--relay` the
//! sessions of nodes that cannot reach each other directly. With `--ws` it
//! also takes WebSocket stream carriers and with `--tcp` plain TCP ones, so a
//! node whose UDP is blocked still reaches it. It admits only the nodes it
//! lists with `--member`, or every node with `--open`. With `--diagnostics` it
//! also serves its counters over HTTP, read-only.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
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
    /// peer id. Off by default: the hub then carries topics only. `--ws` and
    /// `--tcp` turn it on, since stream carriers exist only in the relay role.
    #[arg(long)]
    pub relay: bool,

    /// A WebSocket carrier address to bind (`<ip>:<port>`), printed as
    /// `<peer id>@ws://<ip>:<port>` after the hub's own address. Repeatable.
    /// Implies `--relay`: carriers are how a node whose UDP is blocked still
    /// reaches the hub.
    #[arg(long, value_name = "ADDR")]
    pub ws: Vec<SocketAddr>,

    /// A plain TCP carrier address to bind (`<ip>:<port>`), printed as
    /// `<peer id>@tcp://<ip>:<port>` after the hub's own address and any
    /// `--ws` lines. Repeatable. Implies `--relay`.
    #[arg(long, value_name = "ADDR")]
    pub tcp: Vec<SocketAddr>,

    /// The PEM certificate chain that puts every `--ws` listener behind
    /// `wss://`, with `--ws-tls-key`.
    #[arg(long, value_name = "PEM", requires_all = ["ws", "ws_tls_key"])]
    pub ws_tls_cert: Option<PathBuf>,

    /// The PEM private key for `--ws-tls-cert`. The pair is all or nothing:
    /// either flag alone is refused, as is either without `--ws`.
    #[arg(long, value_name = "PEM", requires_all = ["ws", "ws_tls_cert"])]
    pub ws_tls_key: Option<PathBuf>,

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

    /// The file holding the hub's 64-byte hybrid seed (Ed25519 then
    /// ML-DSA-65), so its peer id survives a restart. A legacy 32-byte file is
    /// upgraded once with an independent ML-DSA-65 seed; a missing file gets
    /// both seeds (default: `<rootdir>/hub.key`).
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
        let seeds = defra_pinc::load_or_generate_seeds(&edge, Some(&key_file)).await?;
        let mut hub_config = defra_pinc::HubConfig::new(seeds, self.bind);
        hub_config.public_addrs = self.public_addr.clone();
        let ws_tls = match (&self.ws_tls_cert, &self.ws_tls_key) {
            (Some(cert), Some(key)) => Some((cert.clone(), key.clone())),
            (None, None) => None,
            // clap holds `--ws-tls-cert` and `--ws-tls-key` to each other.
            _ => return Err(Error::IncompleteHubTls),
        };
        if !self.relay {
            match (self.ws.is_empty(), self.tcp.is_empty()) {
                (false, true) => info!(
                    "--ws names WebSocket carriers, which need pinc's relay role: running with --relay"
                ),
                (true, false) => info!(
                    "--tcp names TCP carriers, which need pinc's relay role: running with --relay"
                ),
                (false, false) => info!(
                    "--ws and --tcp name stream carriers, which need pinc's relay role: running \
                     with --relay"
                ),
                (true, true) => {}
            }
        }
        hub_config.relay = self.relay || !self.ws.is_empty() || !self.tcp.is_empty();
        hub_config.ws = self.ws.clone();
        hub_config.tcp = self.tcp.clone();
        hub_config.ws_tls = ws_tls;
        let members = match self.open {
            true => defra_pinc::PincAllowlistConfig::AcceptAll,
            false => {
                defra_pinc::PincAllowlistConfig::Explicit(self.members.iter().cloned().collect())
            }
        };
        let member_count = defra_pinc::hub_member_count(&members)?.unwrap_or(0);
        hub_config.members = members;
        let refusals = hub_config.refusals.clone();
        let carriers_opened = Arc::new(AtomicU64::new(0));
        hub_config.carriers_opened = Some(Arc::clone(&carriers_opened));
        let relay = hub_config.relay;
        let (address, carriers, hub) = defra_pinc::spawn_hub(hub_config, edge.clone()).await?;
        let diagnostics = match self.diagnostics {
            Some(bind) => Some(
                self.serve_diagnostics(bind, member_count, refusals, carriers_opened, edge)
                    .await?,
            ),
            None => None,
        };
        // The hub's own ticket is the first line, as it always was, so a
        // reader that takes one line still gets the address nodes name it by.
        println!("{address}");
        for carrier in &carriers {
            println!("{carrier}");
        }
        info!(
            %address,
            carriers = carriers.len(),
            relay,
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
        carriers_opened: Arc<AtomicU64>,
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
                    carriers_opened: carriers_opened.load(Ordering::Relaxed),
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
    /// How many stream carriers its relay took, WebSocket or TCP: zero
    /// unless it serves `--ws` or `--tcp`.
    carriers_opened: u64,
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

    fn hub(args: &[&str]) -> std::result::Result<HubArgs, clap::Error> {
        Wrapper::try_parse_from(std::iter::once("hub").chain(args.iter().copied())).map(|w| w.hub)
    }

    fn ws(args: &[&str]) -> Vec<SocketAddr> {
        hub(args).expect("hub arguments").ws
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub.ws")]
    fn ws_is_repeatable_and_absent_by_default() {
        assert_eq!(ws(&[]), Vec::new());
        assert_eq!(ws(&["--relay"]), Vec::new());
        assert_eq!(
            ws(&["--ws", "127.0.0.1:0"]),
            vec![SocketAddr::from(([127, 0, 0, 1], 0))]
        );
        assert_eq!(
            ws(&["--ws", "127.0.0.1:0", "--ws", "[::1]:0"]),
            vec![
                SocketAddr::from(([127, 0, 0, 1], 0)),
                SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 0))
            ]
        );
    }

    fn tcp(args: &[&str]) -> Vec<SocketAddr> {
        hub(args).expect("hub arguments").tcp
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub.tcp")]
    fn tcp_is_repeatable_and_absent_by_default() {
        assert_eq!(tcp(&[]), Vec::new());
        assert_eq!(tcp(&["--relay"]), Vec::new());
        assert_eq!(
            tcp(&["--tcp", "127.0.0.1:0"]),
            vec![SocketAddr::from(([127, 0, 0, 1], 0))]
        );
        assert_eq!(
            tcp(&["--tcp", "127.0.0.1:0", "--tcp", "[::1]:0"]),
            vec![
                SocketAddr::from(([127, 0, 0, 1], 0)),
                SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 0))
            ]
        );
        // A hub may serve both kinds at once; they are separate flags.
        let both = hub(&["--ws", "127.0.0.1:1", "--tcp", "127.0.0.1:2"]).expect("both kinds");
        assert_eq!(both.ws, vec![SocketAddr::from(([127, 0, 0, 1], 1))]);
        assert_eq!(both.tcp, vec![SocketAddr::from(([127, 0, 0, 1], 2))]);
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub.tcp")]
    fn a_tcp_address_that_is_not_ip_port_is_refused() {
        let error = hub(&["--tcp", "localhost:0"]).expect_err("not an ip");
        assert!(error.to_string().contains("invalid value"), "{error}");
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub.ws")]
    fn a_ws_address_that_is_not_ip_port_is_refused() {
        let error = hub(&["--ws", "localhost:0"]).expect_err("not an ip");
        assert!(error.to_string().contains("invalid value"), "{error}");
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.hub.ws.tls")]
    fn the_tls_pair_is_all_or_nothing() {
        let cert = PathBuf::from("/tmp/cert.pem");
        let key = PathBuf::from("/tmp/key.pem");
        let parsed = hub(&[
            "--ws",
            "127.0.0.1:0",
            "--ws-tls-cert",
            cert.to_str().unwrap(),
            "--ws-tls-key",
            key.to_str().unwrap(),
        ])
        .expect("a pair");
        assert_eq!(parsed.ws_tls_cert.as_ref(), Some(&cert));
        assert_eq!(parsed.ws_tls_key.as_ref(), Some(&key));

        // Either half alone is refused, by clap, before the hub starts.
        for half in [
            vec![
                "--ws",
                "127.0.0.1:0",
                "--ws-tls-cert",
                cert.to_str().unwrap(),
            ],
            vec!["--ws", "127.0.0.1:0", "--ws-tls-key", key.to_str().unwrap()],
        ] {
            let error = hub(&half).expect_err("an incomplete pair");
            let text = error.to_string();
            assert!(
                text.contains("--ws-tls-key") || text.contains("--ws-tls-cert"),
                "{text}"
            );
        }

        // A TLS pair without `--ws` names no listener to protect.
        let error = hub(&[
            "--ws-tls-cert",
            cert.to_str().unwrap(),
            "--ws-tls-key",
            key.to_str().unwrap(),
        ])
        .expect_err("no listener");
        assert!(error.to_string().contains("--ws"), "{error}");
    }
}
