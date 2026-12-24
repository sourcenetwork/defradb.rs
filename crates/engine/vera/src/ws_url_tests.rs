use super::ws_url;

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn only_the_leading_scheme_is_replaced() {
    assert_eq!(ws_url("http://127.0.0.1:26657"), "ws://127.0.0.1:26657");
    assert_eq!(ws_url("https://vera.example/rpc"), "wss://vera.example/rpc");
    assert_eq!(
        ws_url("https://example.com/rpc/http://segment"),
        "wss://example.com/rpc/http://segment"
    );
    assert_eq!(
        ws_url("http://example.com/rpc?next=https://other"),
        "ws://example.com/rpc?next=https://other"
    );
}

#[test]
fn the_scheme_matches_in_any_case() {
    assert_eq!(ws_url("HTTPS://vera.example/rpc"), "wss://vera.example/rpc");
    assert_eq!(ws_url("Http://vera.example"), "ws://vera.example");
}

#[test]
fn an_address_without_an_http_scheme_is_kept() {
    assert_eq!(ws_url("ws://vera.example"), "ws://vera.example");
    assert_eq!(ws_url("vera.example/http://x"), "vera.example/http://x");
}
