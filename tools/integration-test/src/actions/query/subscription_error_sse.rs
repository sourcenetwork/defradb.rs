use serde_json::Value;

/// An open refusal is only an error frame and a completion.
const MAX_ERROR_STREAM_BYTES: usize = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("failed to read SSE open refusal: {0}")]
    Read(#[from] net::Error),
    #[error("SSE open refusal is not UTF-8: {0}")]
    Utf8(#[from] std::str::Utf8Error),
    #[error("SSE next event does not contain valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("expected exactly SSE next and complete events before EOF")]
    FrameCount,
    #[error("expected SSE next followed by complete before EOF")]
    EventOrder,
    #[error("SSE open refusal exceeded its {MAX_ERROR_STREAM_BYTES}-byte response budget")]
    Budget,
}

/// Buffer only a small open refusal, and distinguish clean EOF from a read error.
pub(super) async fn read_sse_error(mut response: net::http::Response) -> Result<Value, Error> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_ERROR_STREAM_BYTES - body.len() {
            return Err(Error::Budget);
        }
        body.extend_from_slice(&chunk);
    }
    parse_sse_error(std::str::from_utf8(&body)?)
}

fn parse_sse_error(body: &str) -> Result<Value, Error> {
    let body = body.replace("\r\n", "\n");
    let mut frames = body.split_terminator("\n\n");
    let (Some(next), Some(complete), None) = (frames.next(), frames.next(), frames.next()) else {
        return Err(Error::FrameCount);
    };
    if !body.ends_with("\n\n")
        || !has_sse_event(next, "next")
        || !has_sse_event(complete, "complete")
    {
        return Err(Error::EventOrder);
    }
    let data = next
        .lines()
        .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
        .collect::<Vec<_>>();
    Ok(serde_json::from_str(&data.join("\n"))?)
}

fn has_sse_event(frame: &str, expected: &str) -> bool {
    let mut names = frame
        .lines()
        .filter_map(|line| line.strip_prefix("event:").map(str::trim));
    names.next() == Some(expected) && names.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::{parse_sse_error, Error};

    #[test]
    fn open_refusal_requires_next_then_complete() {
        let next = "event: next\ndata: {\"errors\":[{\"message\":\"refused\"}]}\n\n";
        let complete = "event: complete\ndata: {}\n\n";
        let body = format!("{next}{complete}").replace('\n', "\r\n");
        assert_eq!(
            parse_sse_error(&body).unwrap()["errors"][0]["message"],
            "refused"
        );
        assert!(matches!(parse_sse_error(next), Err(Error::FrameCount)));
        assert!(matches!(
            parse_sse_error(&format!("{complete}{next}")),
            Err(Error::EventOrder)
        ));
        assert!(matches!(
            parse_sse_error(&format!("{next}{complete}{next}")),
            Err(Error::FrameCount)
        ));
        assert!(matches!(
            parse_sse_error(&format!("{next}{}", complete.trim_end())),
            Err(Error::EventOrder)
        ));
        assert!(matches!(
            parse_sse_error(&format!("event: next\ndata: malformed\n\n{complete}")),
            Err(Error::Json(_))
        ));
    }
}
