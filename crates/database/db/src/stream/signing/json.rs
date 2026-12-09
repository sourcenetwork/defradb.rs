//! The session frames' JSON form, the one the HTTP WebSocket carries.
//!
//! The server sends `{"wave": n, "blocks": [hex, …]}`, `{"response": …}` and
//! `{"error": "message_too_large"}`; the client sends the [`SessionStart`]
//! object and `{"wave": n, "signatures": [hex, …]}`.

use bytes::Bytes;
use query::executor::QueryResponse;
use serde_json::{json, Value};

use super::{ClientFrame, Inbound, ServerFrame, SessionStart, WaveAnswer};
use crate::stream::FrameError;

const MESSAGE_TOO_LARGE: &str = "message_too_large";

/// A server frame as JSON.
pub fn encode_server(frame: &ServerFrame) -> Value {
    match frame {
        ServerFrame::Wave { wave, blocks } => {
            json!({"wave": wave, "blocks": blocks.iter().map(hex::encode).collect::<Vec<_>>()})
        }
        ServerFrame::Response(response) => json!({ "response": response }),
        ServerFrame::MessageTooLarge => json!({ "error": MESSAGE_TOO_LARGE }),
    }
}

/// The server frame `value` holds, as a client reads it.
pub fn decode_server(value: Value) -> crate::Result<ServerFrame> {
    Ok(server_frame(value)?)
}

/// [`decode_server`], failing with the frame's reason.
fn server_frame(mut value: Value) -> Result<ServerFrame, FrameError> {
    if value.get("error").and_then(Value::as_str) == Some(MESSAGE_TOO_LARGE) {
        return Ok(ServerFrame::MessageTooLarge);
    }
    if let Some(blocks) = value.get("blocks").and_then(Value::as_array) {
        let wave = value
            .get("wave")
            .and_then(Value::as_u64)
            .ok_or_else(|| FrameError::Protocol("missing wave number".into()))?;
        let blocks = blocks
            .iter()
            .map(|block| {
                let block = block
                    .as_str()
                    .ok_or_else(|| FrameError::Protocol("invalid block".into()))?;
                hex::decode(block)
                    .map(Bytes::from)
                    .map_err(|error| FrameError::Protocol(error.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(ServerFrame::Wave { wave, blocks });
    }
    if let Some(response) = value.get_mut("response").map(Value::take) {
        return serde_json::from_value::<QueryResponse>(response)
            .map(ServerFrame::Response)
            .map_err(|error| FrameError::Protocol(error.to_string()));
    }
    Err(FrameError::Protocol("unexpected message".into()))
}

/// A client frame as JSON.
pub fn encode_client(frame: &ClientFrame) -> Value {
    match frame {
        ClientFrame::Start(start) => json!({
            "query": start.query,
            "operationName": start.operation_name,
            "variables": start.variables,
            "txn_id": start.txn_id,
            "public_key_hex": start.public_key_hex,
        }),
        ClientFrame::Signatures(answer) => {
            json!({"wave": answer.wave, "signatures": answer.signatures})
        }
    }
}

/// The session's first message, as the server reads it.
pub fn decode_start(text: &str) -> Inbound {
    match serde_json::from_str::<Value>(text).and_then(serde_json::from_value::<SessionStart>) {
        Ok(start) => Inbound::Start(start),
        Err(error) => Inbound::Unreadable(error.to_string()),
    }
}

/// A message after the first, as the server reads it: an answer, another
/// start, a readable message that is neither, or text that is not JSON.
pub fn decode_answer(text: &str) -> Inbound {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return unreadable();
    };
    if value.get("query").is_some() {
        return match serde_json::from_value::<SessionStart>(value) {
            Ok(start) => Inbound::Start(start),
            Err(error) => Inbound::Malformed(error.to_string()),
        };
    }
    match serde_json::from_value::<WaveAnswer>(value) {
        Ok(answer) => Inbound::Signatures(answer),
        Err(error) => Inbound::Malformed(error.to_string()),
    }
}

/// A message no answer can be read from, such as a binary one.
pub fn unreadable() -> Inbound {
    Inbound::Unreadable(
        serde_json::from_value::<WaveAnswer>(Value::Null)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default(),
    )
}
