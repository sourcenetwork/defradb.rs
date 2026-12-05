use std::fs;

use super::{certificates, concrete, meaningful_error};
use crate::commands::client::get_url;
use crate::config::Config;

#[test]
fn the_last_error_line_is_reported() {
    let output = "starting\nError: first\nlisten failed: error binding port\nshutting down\n";
    assert_eq!(
        meaningful_error(output).as_deref(),
        Some("listen failed: error binding port")
    );
}

#[test]
fn an_error_prefix_is_stripped() {
    assert_eq!(
        meaningful_error("info\nError: invalid config: bad\n\n").as_deref(),
        Some("invalid config: bad")
    );
}

#[test]
fn output_without_an_error_is_reported_whole() {
    assert_eq!(
        meaningful_error("just logs\nmore logs\n").as_deref(),
        Some("just logs\nmore logs")
    );
}

#[test]
fn no_output_reports_nothing() {
    assert_eq!(meaningful_error(" \n\n"), None);
}

fn self_signed_pem() -> String {
    rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .expect("certificate")
        .cert
        .pem()
}

#[test]
fn a_self_signed_certificate_is_read_to_be_trusted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("server.crt");
    fs::write(&path, self_signed_pem()).unwrap();

    assert_eq!(certificates(&path).expect("read").len(), 1);
}

#[test]
fn every_certificate_of_a_chain_is_read() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("server.crt");
    fs::write(&path, self_signed_pem() + &self_signed_pem()).unwrap();

    assert_eq!(certificates(&path).expect("read").len(), 2);
}

#[test]
fn a_file_without_a_certificate_is_reported() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("server.crt");
    fs::write(&path, "not a certificate\n").unwrap();
    let error = certificates(&path).unwrap_err().to_string();

    assert!(error.ends_with("it holds no PEM certificate"), "{error}");
}

fn config_in(rootdir: &std::path::Path) -> Config {
    let mut config = Config {
        rootdir: rootdir.to_path_buf(),
        ..Config::default()
    };
    config.api.address = "127.0.0.1:9181".into();
    config
}

#[test]
fn certificates_start_would_find_make_the_check_use_https() {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::create_dir(dir.path().join("certs")).unwrap();
    fs::write(dir.path().join("certs/server.crt"), self_signed_pem()).unwrap();
    fs::write(dir.path().join("certs/server.key"), "key").unwrap();
    let mut config = config_in(dir.path());
    config.discover_api_certificates();

    assert_eq!(get_url(&config, None), "https://127.0.0.1:9181");
}

#[test]
fn without_certificates_the_check_uses_http() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut config = config_in(dir.path());
    config.discover_api_certificates();

    assert_eq!(get_url(&config, None), "http://127.0.0.1:9181");
}

#[test]
fn configured_certificates_are_not_replaced_by_discovered_ones() {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::create_dir(dir.path().join("certs")).unwrap();
    fs::write(dir.path().join("certs/server.crt"), "").unwrap();
    fs::write(dir.path().join("certs/server.key"), "").unwrap();
    let mut config = config_in(dir.path());
    config.api.pubkey_path = "/etc/defra/api.crt".into();
    config.discover_api_certificates();

    assert_eq!(config.api.pubkey_path, "/etc/defra/api.crt");
    assert!(config.api.privkey_path.is_empty());
}

#[test]
fn an_address_with_a_port_is_checked_as_it_is() {
    assert_eq!(concrete("127.0.0.1:9181").unwrap(), "127.0.0.1:9181");
}

#[test]
fn port_zero_is_replaced_by_a_free_port_the_check_can_reach() {
    let address = concrete("127.0.0.1:0").expect("a free port");
    let (host, port) = address.rsplit_once(':').unwrap();
    assert_eq!(host, "127.0.0.1");
    assert_ne!(port.parse::<u16>().unwrap(), 0);
    // Free, so the node can bind it.
    std::net::TcpListener::bind(&address).expect("the port is free");
}
