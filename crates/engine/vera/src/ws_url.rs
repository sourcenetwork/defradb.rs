/// The websocket URL a Vera node serves at `rpc_url`: a leading `http://`
/// becomes `ws://` and `https://` becomes `wss://`, in any case. The rest of
/// the URL, its path and query included, is kept as written, so a scheme
/// that appears inside the path is not rewritten.
pub(crate) fn ws_url(rpc_url: &str) -> String {
    for (http, ws) in [("http://", "ws://"), ("https://", "wss://")] {
        if let Some(scheme) = rpc_url.get(..http.len()) {
            if scheme.eq_ignore_ascii_case(http) {
                return format!("{ws}{}", &rpc_url[http.len()..]);
            }
        }
    }
    rpc_url.to_owned()
}

#[cfg(test)]
#[path = "ws_url_tests.rs"]
mod tests;
