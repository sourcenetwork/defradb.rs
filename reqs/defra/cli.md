# `defra.cli.config.rootdir`: A relative root selects the same files as its absolute path

- **Parents:** ["go.node"]
- **Scenarios:** ["node::rootdir::relative_and_absolute_roots_share_paths", "node::rootdir::checkpoint_uses_the_selected_root_once", "node::rootdir::empty_file_keyring_opens_under_the_selected_root"]

From a fixed working directory, `--rootdir workspace`, `DEFRA_ROOTDIR=workspace` and the absolute path to `workspace` select the same `workspace/config.yaml`, datastore and file keyring. The flag wins over the environment. Relative `datastore.path` and `keyring.path` start at that root exactly once, even before the directories exist. Absolute paths stay unchanged. A newly created `config.yaml` keeps the defaults `data` and `keys` relative to its own directory.

When the selected store has no manifest, `defradb storage checkpoint <destination>` exits 1 with `Error: invalid datastore type: storage checkpoint source has no manifest: <absolute store path>` and creates neither store nor checkpoint.
With a new file keyring, `defradb keyring list` creates the selected directory, prints `No keys found in the keyring.` and exits 0. On Unix, a relative root stays in the actual working directory even if its name contains non-UTF-8 bytes.

# `defra.cli.config.go_layout`: A Go-written `config.yaml` loads with every key it sets

- **Parents:** ["go.node"]
- **Scenarios:** ["node::go_config::a_go_config_runs_p2p_on_pinc", "node::go_config::a_go_config_disables_p2p"]

A rootdir whose `config.yaml` Go DefraDB wrote starts a node with the settings in that file. Go writes its keys through viper, which lowercases them, so each key Go spells differently sets its Rust equivalent: `net.p2pdisabled` → `net.p2p_disabled`, `net.p2pblocksynctimeout` → `net.p2p_block_sync_timeout`, `api.pubkeypath` → `api.pubkey_path`, `api.privkeypath` → `api.privkey_path`, `api.allowed-origins` → `api.allowed_origins`, `datastore.maxtxnretries` → `datastore.max_txn_retries`, `datastore.noencryption` → `datastore.no_encryption`, `datastore.nosearchableencryption` → `datastore.no_searchable_encryption`, `datastore.nosigning` → `datastore.no_signing`, `datastore.defaultkeytype` → `datastore.default_key_type`, `log.colordisabled` → `log.color_disabled`, `secretfile` → `secret_file`, `telemetry.disabled` → `telemetry_disabled` and `replicator.retryintervals` → `replicator_retry_intervals`. Section names match case-insensitively and keys within a section are lowercased first, as viper reads them. Relative `datastore.path`, `keyring.path`, `api.pubkeypath` and `api.privkeypath` resolve against the rootdir, as Go's `ConfigPaths` do.

A node started from a Go config with `net.p2pdisabled: false` runs P2P on pinc and lists its pinc address (`<peer id>@<ip>:<port>`) in its peer info; one with `net.p2pdisabled: true` starts without P2P and its peer info is an empty list.

A Rust key that is present in the same section wins over its Go spelling. Keys only Go has (`api.audience`, `log.caller`, and libp2p's `net.p2paddresses`, `net.pubsubenabled` and `net.relay`) are ignored, with one warning each when the value is not Go's default (`""`, `false`, `[/ip4/127.0.0.1/tcp/9171]`, `true`, `false`). `datastore.badger.valuelogfilesize` and viper's `""` rootdir key are dropped without a warning. `log.format: csv` still fails to load, with a parse error naming `csv`: defradb.rs has no CSV log format.

# `defra.cli.config.unknown_net_key`: An unknown `net` key fails the load

- **Parents:** ["defra.cli.config.go_layout"]
- **Scenarios:** ["node::go_config::an_unknown_net_key_fails_the_load"]

A `config.yaml` whose `net` section holds a key the node has no setting for (after known Go and legacy Rust keys are handled) fails to load with ``failed to parse config file <path>: unknown field `<key>`, expected one of …``, naming the key and every key the section takes. A misspelt `net.pinc_allowed_peers` stops the start.

# `defra.cli.config.global_options`: The last explicit value of a single-value global option wins

- **Parents:** ["defra"]
- **Scenarios:** ["cli_surface_tests::the_last_global_value_wins_across_command_levels", "cli_surface_tests::global_precedence_preserves_lists_and_local_conflicts"]
- **Scope:** "Native tests in crates/entry-points/cli/tests/integration/cli_surface_tests.rs: Testo cannot inspect parsed values before a command is dispatched or vary the same option across multiple command levels."

When a single-value global option appears more than once, the last explicit value wins, including when the command or a nested command separates two occurrences. For example, `--log-level info version --log-level debug` selects `debug`, just as it does with both flags before or after `version`. A value from the environment never replaces an explicit one. Repeatable lists still collect values, and repeating a single-value local option such as `version --format` is still a usage conflict.

# `defra.cli.config.legacy_rust_net`: Load pre-pinc-only Rust config files

- **Parents:** ["defra.cli.pinc"]
- **Scope:** "the three admission scenarios run in-process because changing the live stream allowlist is an embedder API with no HTTP or CLI surface; the loader, bind and warning scenarios run through those clients too"
- **Scenarios:** ["node::go_config::a_legacy_rust_config_starts", "node::go_config::a_legacy_allowlist_must_be_migratable", "node::go_config::a_malformed_current_allowlist_fails_the_load", "node::go_config::a_legacy_allowlist_restricts_inbound_peers", "node::go_config::an_empty_legacy_allowlist_preserves_the_current_restriction", "node::go_config::an_equivalent_legacy_allowlist_preserves_the_current_restriction", "node::go_config::legacy_net_migrations_warn", "node::go_config::legacy_bind_settings_migrate", "node::go_config::legacy_bind_values_preserve_current_settings", "node::go_config::conflicting_legacy_bind_settings_fail_the_load", "node::go_config::malformed_legacy_bind_settings_fail_the_load", "node::go_config::malformed_current_bind_settings_name_the_current_setting", "node::go_config::a_flag_replaces_a_malformed_current_allowlist", "node::go_config::a_flag_replaces_a_malformed_current_bind", "node::go_config::a_malformed_flag_allowlist_fails_the_start"]

A Rust `config.yaml` written before #3415 warns for each removed `net` key it handles. An ignored key's warning names the replacement setting when one exists and explains when pinc has no equivalent.

A valid nonempty `net.iroh_allowed_peers` list supplies `net.pinc_allowed_peers` if the latter is absent. An empty legacy list preserves the current setting. Both a migrated restriction and a preserved current restriction refuse unlisted inbound peers until they are allowed. Warnings distinguish migration, an empty legacy list, and a current list that names the same pinc peers in any order, with duplicates or any letter case. A malformed legacy list fails with `cannot migrate net.iroh_allowed_peers: expected a list`. A non-string entry reports `entry <position> must be a string`. An invalid peer ID reports `entry <position> (<quoted ID>): <pinc parse error>`. Positions are one-based. A nonempty list that conflicts with the current list fails with `cannot migrate net.iroh_allowed_peers: the lists differ`. All errors from this step are prefixed by `failed to parse config file <path>:`. Legacy allowlist errors end with `set net.pinc_allowed_peers to the intended pinc peer IDs and remove net.iroh_allowed_peers`.

Non-null `net.iroh_bind_addr` and `net.iroh_bind_port` supply `net.pinc_bind_addr` and `net.pinc_bind_port` when absent. A null legacy setting leaves the current setting intact. Equal typed values keep the current setting. A different explicit current setting, including null, fails with `cannot migrate net.<legacy key>: conflicts with net.<current key>` and ends with `set net.<current key> to the intended bind value and remove net.<legacy key>`. A malformed legacy bind, or the current bind paired with it, fails with `invalid net.<key>: <parse error>`, including when the legacy value is null.

`defradb start` flags are applied after the file, and the check runs once on the config they leave: a `--pinc-allowed-peers`, `--pinc-bind-addr` or `--pinc-bind-port` flag is the effective setting and overrides both the legacy `net.iroh_*` value and the current `net.pinc_*` one. A malformed or conflicting value in the file that a flag replaces therefore does not fail the start, and a malformed flag value fails it with `invalid config: <the endpoint's words>` (`defra.cli.pinc.config_check`). Without a replacing flag the file's value is validated as above, once, with `invalid net.pinc_allowed_peers: <reason>` for the allowlist even when the legacy list is empty or the file has none.

# `defra.cli.pinc`: A CLI node's pinc settings

- **Parents:** ["defra"]
- **Scenarios:** ["hub::nodes_replicate_a_subscribed_collection_through_a_cli_hub", "node::go_config::a_go_config_runs_p2p_on_pinc", "net::cli_hub::a_node_started_with_peers_dials_them"]

A node started with `defradb start` binds its pinc endpoint on `net.pinc_bind_addr` (`--pinc-bind-addr`, `127.0.0.1` when unset, as Go's CLI listens on loopback by default) and `net.pinc_bind_port` (`--pinc-bind-port`, 9171 when unset, `defra.cli.pinc.default_port`), runs topics through the hubs `net.pinc_hubs` names (`--pinc-hubs`) or directly over its connections when it names none, admits inbound connections only from the peer ids `net.pinc_allowed_peers` lists (`--pinc-allowed-peers`, every peer when empty), and dials each of `net.peers` (`--peers`) once started, without waiting for it. A node bound where other hosts can reach it with an empty `net.pinc_allowed_peers` starts and logs one warning that any peer may connect. A peer address is `<peer id>@<udp address>`, and a hub's is too, or names one of its stream carriers (`defra.cli.pinc.hub_carriers`); any other fails the start with `invalid config: invalid pinc address <address>: …`.

The FFI and `defra-node` embedders bind loopback the same way when they name no bind, `defra.cli.pinc.embedder_bind`.

# `defra.cli.pinc.block_sync_timeout`: The configured block-sync timeout bounds the whole fetch

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["node::go_config::a_go_config_carries_a_long_block_sync_timeout", "node::go_config::a_go_config_waits_for_a_pinc_answer_after_36_seconds_when_set_to_40", "node::go_config::a_go_config_reads_a_zero_block_sync_timeout_as_the_default", "node::go_config::a_zero_block_sync_timeout_flag_uses_the_default", "node::go_config::a_block_sync_timeout_flag_reaches_the_node", "start_tests::zero_block_sync_timeout_from_environment_uses_the_default", "defra_pinc::tests::block_sync::handoff_waits_until_the_last_provider_finishes_setup", "defra_pinc::tests::block_sync::shutdown_rejects_an_unfinished_handoff_only_once", "defra_pinc::tests::request_write::a_trickling_car_request_still_has_a_total_setup_deadline", "p2p::sync::coordinator::dag_fetcher::tests::slow_setup_failure_spends_the_stall_budget"]

`net.p2p_block_sync_timeout` (`--p2p-block-sync-timeout`, `DEFRA_P2P_BLOCK_SYNC_TIMEOUT`) is the seconds a pinc block sync waits for a provider's blocks once its request is written; it defaults to 30 and Go's `net.p2pblocksynctimeout` maps onto it. Zero uses the default, as it does in Go and the FFI, whether it comes from the config file, the flag or the environment. The Go-config and start-flag harnesses carry the loaded value into the node's pinc configuration, and P2P status reports the effective value. Stream setup has a separate total deadline of ten seconds plus the request write timeout. Time spent in setup counts when deciding whether a failed request was a fast refusal. The coordinator's completion watchdog and the collection-version and lens block waits are that timeout plus five seconds, so blocks accepted before pinc's CAR timeout have time to land. The coordinator starts the watchdog at successful transport handoff. Pinc returns the query ID when each provider has written its request, failed setup or been cancelled by a winning response, so stream setup consumes none of the CAR read budget. If the endpoint stops during setup, the pending call returns an error instead of a query ID. Once a walk has made progress, its original quantum deadline still caps this wait. A real pinc provider that delivers after 36 seconds completes when the node is configured for 40 seconds; the previous fixed 35-second watchdog would have abandoned it.

# `defra.cli.pinc.embedder_bind`: An embedder that names no pinc bind binds loopback

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["net::pinc_bind::a_node_that_names_no_bind_binds_loopback"]

A `defra-node` embedder whose `PincConfig` keeps its default `bind`, and an FFI host whose `listening_addresses` is empty, bind the pinc endpoint on `127.0.0.1`, as `defradb start` does, so only this host can connect: the node's peer info lists a loopback address. Unlike `defradb start` they bind a port the OS picks, since one process may run several nodes. An embedder that names a bind, `0.0.0.0:<port>` included, binds it.

# `defra.cli.pinc.default_port`: A CLI node keeps its pinc port across restarts

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["net::pinc_bind::a_cli_node_restarted_on_the_default_port_is_reached_by_its_replicator"]

A node started with `defradb start` and no `net.pinc_bind_port` (`--pinc-bind-port`) binds UDP port 9171, the port Go DefraDB listens on by default, and lists `<peer id>@<ip>:9171` in its peer info. Restarted the same way on the same rootdir, it binds 9171 again under the same peer id, so a peer holding its address, such as a node replicating to it, reaches it again without being told a new one. `--pinc-bind-port 0` lets the OS pick a port, which may change on each start.

# `defra.cli.pinc.public_addrs`: A node lists the addresses peers can reach

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["node::go_config::a_configured_public_address_is_listed_first", "addr::tests::a_wildcard_bind_lists_every_interface_but_loopback_and_public_first", "p2p::tests::pinc::a_public_address_is_listed_first"]

The addresses in `net.pinc_public_addrs` (`--pinc-public-addrs`, each `<ip>:<port>`: a public address in front of a NAT, a forwarded port; the FFI's `pinc_public_addrs`, comma-separated) come first in the node's peer info, ahead of the addresses it binds. A node bound on a wildcard address lists the address of each of its interfaces, and never a loopback or IPv6 link-local one; only a node bound on loopback lists loopback. Its shareable address is never loopback unless it bound loopback. An FFI `pinc_public_addrs` entry that is not an `<ip>:<port>` fails `defra_node_new` with `invalid pinc_public_addrs address '<entry>': …`.

# `defra.cli.pinc.config_check`: `defradb start` refuses pinc settings the endpoint would refuse, before it starts

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["net::pinc_bind::an_allowlist_entry_that_is_no_peer_id_fails_the_start", "net::pinc_bind::a_fifth_hub_fails_the_start", "net::pinc_bind::a_flag_replaces_an_allowlist_its_file_would_refuse"]

With its config checked, before the node starts: a `net.pinc_allowed_peers` (`--pinc-allowed-peers`) entry that is not a peer id fails with `invalid config: invalid pinc allowlist entry <entry>: …`, and more than four `net.pinc_hubs` (`--pinc-hubs`) fail with `invalid config: a pinc node names at most 4 hubs, not <count>`, the words the pinc endpoint's start would fail with. The check runs on the config the flags leave, so a flag that replaces a setting the file would fail with, or `--no-p2p`, starts the node.

# `defra.cli.pinc.max_connections`: A node holds its configured pinc sessions, past which only racing dials go, and refuses the next peer

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["net::pinc_max_connections::a_node_with_a_full_table_refuses_the_next_peer", "node::transport::tests::pinc_max_connections_sets_the_connection_limit", "test_net_config_validate_refuses_a_connection_limit_pinc_cannot_run", "start_refuses_a_connection_limit_flag_pinc_cannot_run"]

A node holds at most `net.pinc_max_connections` (`--pinc-max-connections`; the FFI's `pinc_max_connections`, where 0 keeps the default; `PincConfig::max_connections` for a `defra-node` embedder) established sessions with peers, 64 by default, except that dials racing each other or an incoming peer can go past it, up to its session table (below). pinc's session table, which the node's hub sessions share, holds the power of two at or above the setting, and pinc reserves about 360 KiB per slot of it when the node starts; at a power of two, then, each hub takes one of the setting's slots: a node of 2 naming one hub holds one peer. With the table or the limit full the next peer is refused and no open session is closed to make room (no eviction): the refused peer's connect fails (`failed to connect: timeout dialing <peer id>` when the table is full) and the node's active peers still list only the peers it held. A peer dropped at a full table is counted in pinc's `NodeStats.dropped_in` with the node's other dropped datagrams; pinc has no counter of its own for refusals. The limit bounds sessions that are up: pinc checks it when a dial starts and when an incoming handshake ends, not when a dial completes, so dials that race each other or an incoming peer can take the node past it, up to its table (sourcenetwork/pinc#786). On a node with P2P on, a setting outside 1 to 65,536 fails the config check with `invalid config: the pinc connection limit must be between 1 and 65536, not <n>`, and an FFI one fails `defra_node_new` with `pinc_max_connections: …`. With P2P off (`--no-p2p`, `net.p2p_disabled`, the FFI's `disable_p2p`) the node runs no pinc and the setting goes unchecked, as its other pinc settings do.

# `defra.cli.pinc.node_options`: A node's options report pinc's settings, in one shape

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["node::tests::options_report_pinc_settings_in_the_shape_the_cli_reports", "commands::start::server_http::node_options::tests::reports_pinc_settings_without_disclosing_configuration", "net::pinc_bind::a_cli_node_reports_its_pinc_settings_in_its_options"]

`GET /api/v0/node/options` on a `defradb start` node and `defra_node_options` on an FFI node answer the same `P2P` section: `BindAddress` (`<redacted>` when the node runs P2P, null otherwise), `PublicAddresses`, `BootstrapPeers`, `Hubs` and `AllowedPeers` (one `<redacted>` per entry), `EnableClearBackoffOnRetry` (`false`) and `PrivateKey`. `DB.P2PBlockSyncTimeout` gives the effective block sync timeout in nanoseconds (`net.p2p_block_sync_timeout` on a CLI node, 30 s by default), null without P2P. This differs from Go on purpose: Go's `P2P` section holds libp2p's `ListenAddresses`, `EnablePubSub` and `EnableRelay`, which a pinc node has no use for, and no `Hubs`, `AllowedPeers` or `PublicAddresses`. The HTTP route is read under rust-http and cli; the in-process client has no call for it.

# `defra.cli.pinc.bootstrap_nac`: A node dials its bootstrap peers as itself

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["net::nac_bootstrap::a_node_with_access_control_dials_its_bootstrap_peers"]

The bootstrap peers a node's configuration names (`net.peers`, `--peers`; `PincConfig::bootstrap_peers` for a `defra-node` embedder) are dialed by the node on its own behalf once it has started. Node access control gates a caller's `connect`, not these dials: a node started with node access control enabled and a bootstrap peer connects to that peer, which its `ActivePeers` (asked by its NAC owner) then lists.

# `defra.cli.hub`: `defradb hub` runs a pinc hub

- **Parents:** ["defra"]
- **Scenarios:** ["hub::nodes_replicate_a_subscribed_collection_through_a_cli_hub", "net::cli_hub::a_cli_hub_exits_0_on_sigint", "net::cli_hub::a_cli_hub_exits_0_on_sigterm", "net::cli_hub::a_cli_hub_keeps_its_peer_id_across_a_restart"]

`defradb hub` binds a pinc hub on `--bind` (`127.0.0.1:9172` by default), prints its address `<peer id>@<ip>:<port>` on one line of standard output, and runs until SIGINT or SIGTERM, then exits 0. Its key lives in `--key-file` (`<rootdir>/hub.key` by default), created when missing, so the hub keeps its peer id across restarts. Two nodes naming an open hub (`--open`) in `--pinc-hubs`, connected and subscribed to the same collection, replicate a document created on one to the other. Who the hub admits is `defra.cli.hub.members`.

Each `--public-addr` (`<ip>:<port>`, repeatable) is listed first in the printed address. A hub bound on a wildcard address lists its interfaces' addresses but never loopback; with none of those and no `--public-addr` it fails to start rather than print an address no node can reach. `--relay` (off by default) adds pinc's relay role, `defra.cli.hub.relay`.

# `defra.cli.hub.relay`: A relaying hub's members reach each other by peer id

- **Parents:** ["defra.cli.hub"]
- **Scenarios:** ["tests::hub_members::a_stopped_relay_releases_its_listen_address", "net::pinc_relay::members_of_a_relaying_hub_connect_by_peer_id_alone", "net::pinc_relay::members_of_a_hub_that_does_not_relay_cannot_connect_by_peer_id_alone", "tests::relay::members_of_a_relaying_hub_reach_each_other_by_id_alone", "endpoint::route_path_tests::a_path_through_a_relay_reports_relay_and_no_address"]

Two nodes naming a hub that runs the relay role connect by peer id alone, with no address of each other: `ConnectPeers` naming only the peer id succeeds and `ActivePeers` lists the peer. The relay carries the session until a direct path works; while it does, the peer's connection details report path `relay` and no remote address, and `direct` with the peer's address once a direct path took over. Through a hub without the role the same connect fails. Without carriers the relay runs over UDP only, and a node whose UDP is blocked is not reached through it; a hub serving `--ws` carriers reaches it over WebSocket (`defra.cli.hub.ws`), and one serving `--tcp` carriers over a plain TCP stream (`defra.cli.hub.tcp`).

# `defra.cli.hub.ws`: A hub serves WebSocket carriers when asked

- **Parents:** ["defra.cli.hub"]
- **Scenarios:** ["net::pinc_ws_carrier::a_hub_with_ws_serves_its_carrier_and_its_members_replicate_through_it", "net::pinc_ws_carrier::a_dead_carrier_ticket_carries_no_document", "commands::hub::tests::ws_is_repeatable_and_absent_by_default", "commands::hub::tests::a_ws_address_that_is_not_ip_port_is_refused"]

`defradb hub --ws <ip>:<port>` (repeatable) binds a TCP listener that serves pinc's relay-role stream carriers as WebSockets: a `GET` request carrying `Sec-WebSocket-Key` is answered with RFC 6455's `101 Switching Protocols`, and pinc frames the stream from there. A `GET` without that key gets no 101 and is not read as a carrier. A connection that sends anything else on a plain listener is served as a raw TCP carrier instead. `--ws` turns on `--relay` (`defra.cli.hub.tcp` too), since carriers exist only in the relay role, and the hub logs `--ws names WebSocket carriers, which need pinc's relay role: running with --relay` when it was not asked for separately.

The hub prints its own ticket on the first line of standard output, as it always has, then one line per advertised address of each stream listener: `<peer id>@ws://<ip>:<port>` for each of a WebSocket listener's, and after those one per advertised address of each TCP listener (`defra.cli.hub.tcp`). A hub bound on a wildcard address lists its interfaces' addresses for a carrier too, so `--public-addr` names a carrier's address as well. It supplies only the host: each carrier keeps its own listener's port, so `--ws 0.0.0.0:9000 --public-addr 203.0.113.1:443` prints `…@ws://203.0.113.1:9000`, not `:443`.

A node names a hub by one address per ticket: `<peer id>@ws://<ip>:<port>` for a WebSocket carrier, `<peer id>@wss://<ip>:<port>` for one behind TLS, `<peer id>@tcp://<ip>:<port>` for a plain TCP one (`defra.cli.hub.tcp`), and `<peer id>@<ip>:<port>` for the hub's UDP socket, as before. A ticket naming more than one address, or none, is refused: `invalid config: pinc hub <ticket> names <n> addresses: a hub is named by one, its UDP socket or a stream carrier`, and one with no address `invalid config: pinc hub <ticket> names 0 addresses: …`. A scheme the node does not speak is refused with `invalid config: pinc hub <scheme>://<addr> names an address this node does not speak: a hub is <ip>:<port>, tcp://<ip>:<port>, ws://<ip>:<port> or wss://<ip>:<port>`.

A node naming only a WebSocket ticket of a hub that lists it starts, subscribes, publishes and replicates documents through it, with no UDP path to the hub at all: the carrier carries its topic messages and its peer-to-peer fetches. The relay's `carriers` limit is 256; a carrier past it is closed after its handshake while the carriers that are up keep working.

# `defra.cli.hub.ws.tls`: A hub behind TLS serves `wss://` carriers

- **Parents:** ["defra.cli.hub.ws"]
- **Scenarios:** ["net::pinc_ws_carrier::a_wss_hub_with_its_certificate_trusted_replicates_a_document", "commands::hub::tests::the_tls_pair_is_all_or_nothing", "commands::start::tests::the_hub_ca_flag_reaches_the_pinc_endpoint"]

`defradb hub --ws <addr> --ws-tls-cert <pem> --ws-tls-key <pem>` puts every WebSocket listener behind TLS, and prints its carrier lines as `<peer id>@wss://<ip>:<port>`. The certificate chain and the key must be given together: either one alone exits 2 with clap's error naming the other flag, and either one without `--ws` exits 2 naming `--ws`. A certificate or key that cannot be read fails the start.

A node dials an `wss://` carrier over TLS, trusting the system's root certificates plus the one PEM file `net.pinc_hub_ca` (`--pinc-hub-ca`) names; the CLI start path passes that path to pinc's endpoint (`commands::start::tests::the_hub_ca_flag_reaches_the_pinc_endpoint`). A hub whose certificate the node does not trust carries nothing: the TLS handshake fails and the carrier is never opened (not yet exercised by a scenario: the trusted one and the dead-ticket control are what the suite pins today).

# `defra.cli.hub.tcp`: A hub serves plain TCP carriers when asked

- **Parents:** ["defra.cli.hub"]
- **Scenarios:** ["net::pinc_tcp_carrier::a_node_with_only_a_tcp_hub_ticket_replicates_through_it", "net::pinc_tcp_carrier::a_dead_tcp_ticket_carries_nothing", "hub::a_tcp_listener_prints_its_ticket_and_turns_on_the_relay", "commands::hub::tests::tcp_is_repeatable_and_absent_by_default", "commands::hub::tests::a_tcp_address_that_is_not_ip_port_is_refused", "tests::tcp_carrier::a_node_naming_only_a_tcp_ticket_joins_through_it", "tests::tcp_carrier::members_of_a_tcp_only_hub_reach_each_other_by_id", "tests::tcp_carrier::a_dead_tcp_ticket_never_joins"]

`defradb hub --tcp <ip>:<port>` (repeatable) binds a TCP listener that serves pinc's relay-role stream carriers as plain TCP: a node connects and its bytes are the carrier, with no HTTP request and no upgrade first. A hub may serve both kinds at once, since the listener is the same one `--ws` uses, and a `--ws` listener in the clear serves a TCP carrier to a connection that opens with anything but `GET ` as well. `--tcp` turns on `--relay` and logs `--tcp names TCP carriers, which need pinc's relay role: running with --relay` when it was not asked for separately (both flags together log `--ws and --tcp name stream carriers, which need pinc's relay role: running with --relay`).

The hub prints its own ticket on the first line of standard output, then one line per TCP listener after the `--ws` lines: `<peer id>@tcp://<ip>:<port>`, all of that listener's advertised addresses. A hub bound on a wildcard address lists its interfaces' addresses for a TCP carrier too, so `--public-addr` names it as well.

A node naming a `tcp://` ticket reaches that hub over the TCP connection alone: no HTTP upgrade and no TLS, which a `--tcp` listener never serves. A node naming only a TCP ticket of a hub that lists it starts, subscribes, publishes and replicates documents through that hub, with no UDP path to it at all, and its peer-to-peer sessions ride the hub's relay over the TCP carrier.

# `defra.cli.pinc.hub_carriers`: A node's hub ticket says how it reaches the hub

- **Parents:** ["defra.cli.pinc"]
- **Scenarios:** ["net::pinc_ws_carrier::a_hub_with_ws_serves_its_carrier_and_its_members_replicate_through_it", "hub_ticket::tests::each_scheme_sets_exactly_one_address_field", "hub_ticket::tests::an_unknown_scheme_is_refused_with_its_text", "hub_ticket::tests::a_ticket_names_one_address"]

A `net.pinc_hubs` (`--pinc-hubs`) entry is `<peer id>@<ip>:<port>` for the hub's UDP socket, `<peer id>@tcp://<ip>:<port>` for a plain TCP carrier, `<peer id>@ws://<ip>:<port>` for a WebSocket carrier, or `<peer id>@wss://<ip>:<port>` for one behind TLS. Each sets exactly one address on the `pinc::Relay` the endpoint names the hub by: `udp`, `tcp`, `ws`, or `ws` with the node's TLS configuration. A ticket with no UDP address is not an error: a node whose only route to its hub is a carrier starts and reaches it. The errors are `defra.cli.hub.ws`'s.

# `defra.cli.hub.members`: A hub admits only its listed members unless it is open

- **Parents:** ["defra.cli.hub"]
- **Scenarios:** ["net::hub_members::a_closed_hub_relays_only_between_its_members", "net::hub_members::members_replicate_a_document_through_a_closed_hub", "net::hub_members::a_closed_hub_carries_no_document_to_a_node_it_does_not_list", "net::hub_members::an_open_hub_carries_a_document_to_every_node", "net::hub_members::a_node_naming_only_a_hub_that_does_not_list_it_serves_local_queries", "hub::a_hub_member_that_is_not_a_peer_id_fails_the_start", "hub::an_open_hub_takes_no_member"]

A hub is closed unless it runs with `--open`: it admits only the nodes listed with `--member <peer id>` (repeatable; the peer id is the part of a node's address before `@`). Every listed member that names the hub replicates through it as through an open hub. A closed hub with no member starts, admits no node, and logs one warning at start: `the pinc hub lists no member and is not open: it admits no peer; name members with --member, or run it with --open`. `--open` admits every node that reaches the hub. Hubs admitted every node before members existed, so a hub that is to keep doing that needs `--open`.

A node the hub does not list holds no session with it: the hub closes each session the node opens with pinc's access-denied code. The node gets none of the topic messages the members publish through the hub, so a document a member creates, in a collection both subscribe to, never reaches it through the hub. It also can't reach a member through the hub's relay role: `ConnectPeers` naming only the member's peer id fails with `failed to connect: timeout dialing`.

The hub counts each refusal per peer, for `defra.cli.hub.diagnostics` to serve. A refused session counts several times, once for each check pinc asks (protocol and direction), and again on each redial. It counts up to 1024 peers, and evicts none while it runs; refusals of any later peer are counted together.

A topic join that no hub confirms fails after 12 s with `no pinc hub confirmed the join of <topic> within 12s: the hubs may be unreachable, or a closed hub may not list this node (peer id <node peer id>); if so, ask its operator to list it with --member, or run the hub with --open`. An unreachable hub, or one that never confirms joins, times out the same way, so the error names the possible causes instead of a particular hub. A node that names only hubs that refuse it still starts and serves local queries. Its KMS retries unconfirmed topic joins in the background; startup does not grant access to the refusing hub.

A `--member` that is not a peer id fails the start, exit code 1, before an address is printed, with `Error: P2P error: invalid configuration: invalid pinc hub member <value>: a node id is 64 lowercase hex characters`. `--open` with any `--member` exits 2 with clap's `error: the argument '--open' cannot be used with '--member <PEER_ID>'`.

# `defra.cli.hub.diagnostics`: A hub serves its counters when asked

- **Parents:** ["defra.cli.hub"]
- **Scenarios:** ["hub::a_hub_serves_no_diagnostics_unless_asked", "hub::a_hub_serves_its_counters_read_only_with_diagnostics", "hub::a_hub_counts_a_member_listed_twice_once", "hub::a_hub_warns_when_it_serves_diagnostics_beyond_loopback", "commands::hub::tests::diagnostics_with_no_value_serve_on_the_default_address", "net::hub_members::a_closed_hub_carries_no_document_to_a_node_it_does_not_list"]

`defradb hub --diagnostics [<ADDR>]` serves the hub's counters over HTTP on the TCP address `<ADDR>` (`127.0.0.1:9173` when the flag has no value). Without the flag the hub serves no HTTP. Its help text is ``Serve the hub's counters as JSON at `GET /api/v1/hub/stats` on this TCP address (default with no value: `127.0.0.1:9173`). Read-only and unauthenticated; off by default``. Once it listens, before `pinc hub running`, the hub logs `Providing hub diagnostics at http://<ip>:<port>/api/v1/hub/stats` with the address it bound. A bound address that is not loopback adds the warning `the hub serves its diagnostics on an address that is not loopback: anyone who reaches it reads the peer ids the hub refused`. An address it can't bind fails the start, exit code 1, before the hub address is printed, with `Error: failed to serve the hub diagnostics on <ADDR>: <io error>`.

`GET /api/v1/hub/stats` answers 200 with this JSON object:

```json
{"open": false, "members": 2, "refusals": {"<peer id>": 3}, "uncounted_refusals": 0, "max_counted_peers": 1024, "carriers_opened": 0}
```

`open` is whether the hub runs with `--open`, `members` the number of distinct peers it lists with `--member` (ids naming one peer, repeated or in another case, count once; the `members` of its `pinc hub running` log line counts the same way), `refusals` each counted peer's refusals by peer id (`defra.cli.hub.members`), `uncounted_refusals` the refusals of the peers past `max_counted_peers`, together, and `carriers_opened` how many stream carriers its relay took, WebSocket or TCP, which is zero for a hub started without `--ws` or `--tcp` (`defra.cli.hub.ws`, `defra.cli.hub.tcp`). It is the only route: any other method on it, HEAD included, answers 405, and the hub reads no request body.

# `defra.cli.client.url`: Client `--url` accepts an HTTP URL or a bare socket address

- **Parents:** ["defra"]
- **Scenarios:** ["node::client_url::client_commands_accept_http_urls", "node::client_url::every_spelling_of_a_node_url_reaches_the_node_with_a_valid_token", "node::client_url::unsupported_schemes_are_refused_before_authentication", "node::client_url::a_managed_peer_identity_is_refused_over_remote_http", "node::client_url::a_named_identity_is_refused_over_remote_http", "client_tests::client_bare_address_loads_and_gets_http_scheme", "client_tests::a_client_url_replaces_the_configured_address", "client_tests::start_url_still_requires_a_socket_address"]

`defradb --url <endpoint> client ...` accepts both `http://127.0.0.1:9185` and `127.0.0.1:9185`. A URL with a scheme is used as the client endpoint; a bare socket address gets `http://` unless TLS is configured, when it gets `https://`. Every other command, such as `defradb --url http://127.0.0.1:9185 start`, still requires a socket address and refuses the URL with `invalid API address 'http://127.0.0.1:9185': invalid socket address syntax`.

Only `http` and `https` schemes are accepted, including when the input names a scheme without `//`. Any other scheme fails before authentication or networking with `unsupported URL scheme '<scheme>': expected http or https`. A scheme without a host is refused as an invalid URL. An endpoint containing a query or fragment fails before authentication with `query and fragment are not allowed in the endpoint`. Bare host names with numeric ports and bracketed IPv6 addresses remain supported. This URL support covers `--url` and its `DEFRA_API_ADDRESS` environment form on client commands; `api.address` in config.yaml remains a socket address, and a client command given `--url` does not read it.

The client signs and sends the same normalized URL. Before loading an identity, the `--identity` of `client p2p manage` included, it refuses non-loopback HTTP with `identity requires HTTPS outside loopback`. Anonymous HTTP remains available. Embedded credentials fail with `endpoint credentials are not allowed` without echoing them.

# `defra.cli.identity.vera_delegation`: `--identity` acts on a vera.rs node under the identity's own Vera delegation

- **Parents:** ["go.acp.dac.p2p.remote-dac"]
- **Scenarios:** ["acp::dac::p2p::add::acp_p2_p_add_private_document_and_sync_after_adding_relationship_remote_dac", "acp::dac::p2p::update_by_non_creator_on_peer::acp_p2_p_non_creator_updates_indexed_field_on_peer_node_succeeds", "acp::dac::remote_dac_cli::a_cli_ed25519_identity_grants_under_nac_and_reads_dac_status"]

`defradb client --identity <key>` (or `--identity-name`) asks the node for `GET /api/v0/acp/status` first, carrying the identity token as its `Authorization: Bearer` credential. When the answer names a `delegation` audience, the node's document ACP is a vera.rs deployment, and the client sends, as its `Authorization: Bearer` token, a Vera delegation the identity's key signs for that audience's worker and deployment, in place of the identity token it sends any other node. The node authenticates the caller from that delegation and acts on Vera for it: a document actor relationship the identity adds through the CLI is submitted under the identity's authority instead of failing with `no authority to submit ACP changes as <did>: the request's token is not a delegation`. When the status request fails, or its answer names no audience, the client sends the identity token, as before. An Ed25519 identity can therefore read the status and use the delegation on a node with NAC enabled when its identity has `DacStatus`. A secp256k1 key (32 bytes) and an Ed25519 key (64 bytes) both sign delegations.

# `defra.cli.start.vera_identity`: Vera document ACP requires a secp256k1 node identity

- **Parents:** ["defra.cli.identity.vera_delegation"]
- **Scenarios:** ["server_acp::tests::vera_requires_a_secp256k1_identity", "server_acp::tests::embedded_vera_requires_a_secp256k1_identity"]
- **Scope:** "CLI start tests, not testo: a testo node cannot start either the remote or embedded Vera deployment these modes require"

A `defradb start` node whose document ACP is `vera` or `vera-embedded` refuses an `--identity` whose key type is not secp256k1 before opening the store, with `invalid config: document ACP type <type> requires a secp256k1 node identity, got <key type>`. In particular, an ML-DSA seed is never reinterpreted as a secp256k1 key, which would make Vera use an actor DID different from the node identity's DID.

# `defra.cli.query.error_code`: `client query` prints a GraphQL error's code

- **Parents:** ["go.node"]
- **Scenarios:** ["mutation::error_code::an_unknown_collection_mutation_carries_its_code", "mutation::error_code::a_retried_unknown_collection_mutation_carries_its_code"]

`defradb client query` prints the GraphQL response a request with errors gets, as indented JSON on stdout, in the key order Go's `client query` prints: `errors`, then `data`, then `extensions` when the response has some. Each error keeps the `extensions` the server sent, so its `extensions.code` reaches the user; Go prints only each error's `message`, so the error `extensions` are defradb.rs's own. With a `User` collection and no `Nope` collection, `defradb client query 'mutation { add_Nope(input: {name: "x"}) { _docID } }'` prints

```json
{
  "errors": [
    {
      "message": "parse error: Cannot query field \"add_Nope\" on type \"Mutation\".",
      "extensions": {
        "code": "UNKNOWN_MUTATION_COLLECTION"
      }
    }
  ],
  "data": null
}
```

The in-process node and the Rust HTTP client report the same code on the same error. Go reports no code. As before this requirement, the command still exits non-zero and prints `Error: server returned error: <the messages, joined by "; ">` to stderr when the response has errors; Go exits zero.

# `defra.cli.query.envelope`: A successful transport still needs a GraphQL response

- **Parents:** ["go.node"]
- **Scenarios:** ["query_envelope::client_query_requires_data_or_errors"]
- **Scope:** "The native binary test in `crates/entry-points/cli/tests/integration/query_envelope.rs` controls the exact response bytes from a one-request HTTP endpoint. A Testo database never emits a successful envelope with neither data nor errors."

`client query` rejects an HTTP success with no `data` member and no nonempty `errors` list. It exits nonzero, prints no fabricated result on stdout and reports `GraphQL response must contain data or at least one error`. Explicit `data: null` is valid. Responses with errors still print their data and error extensions and exit nonzero, including when data is absent.

# `defra.cli.version`: `defradb version` names the build in Go DefraDB's shape

- **Parents:** ["go.node"]
- **Scenarios:** ["node::version::version_names_the_build_in_go_shape"]

`defradb version` prints one line on stdout, Go DefraDB's line with Rust in place of Go: `defradb <release> (<commit> <commit date>) built with Rust <rustc version> <os>/<arch>`, for example `defradb 0.5.0 (e152b5ca 2026-10-31) built with Rust 1.100.0 macos/aarch64`. `<commit>` is the first 8 characters of the commit the binary was built from, as Go truncates it, and `<commit date>` that commit's date as `YYYY-MM-DD`; a build outside a git checkout prints `unknown` for both. The command prints no log line on stderr; a Go-written config with ignored keys still prints one warning per such key. Go prints the same line on stderr.

`defradb version --full` prints Go's lines, then defradb.rs's own:

```
defradb <release> (<commit> <commit date>)
* HTTP API: v1
* P2P multicodec: /defra/0.0.1
* DocID versions: 1
* Rust: <rustc version> <os>/<arch>
* Commit: <the full commit hash>
* Go compat: <GO_COMPAT_COMMIT> (<GO_COMPAT_BRANCH>, <GO_COMPAT_TAG>)
```

where Go prints `* Go: <go version> <os>/<arch>` in place of the `* Rust:` line and stops there. `, <GO_COMPAT_TAG>` is left out when the tag is empty.

`defradb version --format json` prints, and `GET /api/v1/version` answers, every key Go's `version --format json` prints except `go`, with Go's values for the ones Go fixes and in Go's order: `release`, `commit` (the full hash), `commitDate`, `httpAPI` (`v1`), `docIDVersions` (`1`) and `netProtocol` (`/defra/0.0.1`). After them come defradb.rs's own keys: `version` and `docIdVersions` (the same values as `release` and `docIDVersions`, under the names defradb.rs printed before), `rust` (the `* Rust:` value) and `goCompat` (`{commit, branch, tag}`).

# `defra.cli.config.legacy_rust_p2p`: A Rust config written before the switch to pinc still loads

- **Parents:** ["defra.cli.config.go_layout"]
- **Scenarios:** ["node::legacy_rust_config::a_legacy_rust_config_starts_on_pinc"]

The CLI accepts the retired network settings `p2p_addresses`, `pubsub_enabled`, `relay_enabled`, `max_msg_size`, `max_car_size`, `stream_timeout`, `max_p2p_tasks`, `connection_manager_low_water`, `connection_manager_high_water`, `connection_manager_grace_period_ms`, `max_connections_per_peer`, `resource_memory_mib`, `resource_file_descriptors`, `max_streams_per_peer`, `transport`, `iroh_relay_url`, `iroh_relay_mode`, `iroh_relay_urls`, `iroh_discovery`, `iroh_discovery_origin_domain`, `iroh_pkarr_relay_url`, `iroh_relay_server`, `iroh_max_concurrent_multipath_paths`, `iroh_network_secret`, `iroh_public_collections`, `iroh_service_role`, `iroh_replicator` and `iroh_custom_services`. Each warning names its key and what the operator does instead: `p2p_addresses` names `net.pinc_bind_addr` and `net.pinc_bind_port`, `transport` says `pinc is the only transport`, `pubsub_enabled`, `relay_enabled`, `iroh_relay_url`, `iroh_relay_mode` and `iroh_relay_urls` say `set net.pinc_hubs to use a pinc hub`, `iroh_relay_server` says `run defradb hub and set net.pinc_hubs`, and the keys with no equivalent say `pinc has no equivalent setting`. Legacy bind values and `iroh_allowed_peers` are validated and migrated as `defra.cli.config.legacy_rust_net` specifies, including null binds and an empty allowlist. The node keeps current settings in the file, including `p2p_disabled`. With no pinc bind address configured it listens on loopback.
