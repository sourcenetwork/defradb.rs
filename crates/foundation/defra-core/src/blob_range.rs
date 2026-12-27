//! What a `Range` request asks for, and which bytes of a value answer it.
//!
//! The parse and the resolution are pure arithmetic so the HTTP answer's
//! rules are checked apart from the server.

/// A single byte range as asked, before the value's size is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// `first-last` or `first-`, `last` inclusive and optional.
    From {
        /// The range's first byte.
        first: u64,
        /// The range's last byte, `None` for `first-` (to the value's end).
        last: Option<u64>,
    },
    /// `-n`: the value's last `n` bytes.
    Suffix {
        /// How many of the value's last bytes to serve.
        len: u64,
    },
}

/// Which bytes a request's `Range` header asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeAsk {
    /// No `Range` header, or one in a unit the node does not serve.
    Whole,
    /// A single byte range.
    Bytes(ByteRange),
}

/// What a request is answered with once the value's size is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeAnswer {
    /// 200: the whole value.
    Whole,
    /// 206: bytes `first..=last` of the value.
    Partial {
        /// The first byte served.
        first: u64,
        /// The last byte served, inclusive.
        last: u64,
    },
    /// 416: no byte of the value answers the range.
    Unsatisfiable,
}

/// A `Range` header a `bytes` range cannot be read from (400).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RangeHeaderError {
    /// The header's text, as the 400 body names it.
    #[error("invalid range header: {header}")]
    Invalid {
        /// The header as received.
        header: String,
    },
}

/// The range `header` asks for; a unit other than `bytes` asks for the whole value.
pub fn parse_range(header: &str) -> Result<RangeAsk, RangeHeaderError> {
    let bad = || RangeHeaderError::Invalid {
        header: header.to_owned(),
    };
    let Some((unit, spec)) = header.split_once('=') else {
        return Err(bad());
    };
    let unit = unit.trim();
    if unit.is_empty() {
        return Err(bad());
    }
    if !unit.eq_ignore_ascii_case("bytes") {
        return Ok(RangeAsk::Whole);
    }
    let spec = spec.trim();
    if spec.contains(',') {
        return Err(bad());
    }
    let Some((first, last)) = spec.split_once('-') else {
        return Err(bad());
    };
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        let len = last.parse::<u64>().map_err(|_| bad())?;
        if len == 0 {
            return Err(bad());
        }
        return Ok(RangeAsk::Bytes(ByteRange::Suffix { len }));
    }
    let first = first.parse::<u64>().map_err(|_| bad())?;
    if last.is_empty() {
        return Ok(RangeAsk::Bytes(ByteRange::From { first, last: None }));
    }
    let last = last.parse::<u64>().map_err(|_| bad())?;
    if last < first {
        return Err(bad());
    }
    Ok(RangeAsk::Bytes(ByteRange::From {
        first,
        last: Some(last),
    }))
}

/// Which bytes of a value of `size` bytes answer `ask`.
pub fn resolve_range(ask: RangeAsk, size: u64) -> RangeAnswer {
    let RangeAsk::Bytes(range) = ask else {
        return RangeAnswer::Whole;
    };
    if size == 0 {
        return RangeAnswer::Whole;
    }
    match range {
        ByteRange::From { first, last } => {
            if first >= size {
                return RangeAnswer::Unsatisfiable;
            }
            let last = last.map_or(size - 1, |last| last.min(size - 1));
            RangeAnswer::Partial { first, last }
        }
        ByteRange::Suffix { len } => RangeAnswer::Partial {
            first: size.saturating_sub(len),
            last: size - 1,
        },
    }
}

/// The range as the request spelled it, for the 416 body.
pub fn range_text(range: ByteRange) -> String {
    match range {
        ByteRange::From { first, last } => match last {
            Some(last) => format!("{first}-{last}"),
            None => format!("{first}-"),
        },
        ByteRange::Suffix { len } => format!("-{len}"),
    }
}

/// The 416 answer's message for `ask` over a value of `size` bytes.
pub fn unsatisfiable_message(ask: RangeAsk, size: u64) -> String {
    let asked = match ask {
        RangeAsk::Bytes(range) => range_text(range),
        RangeAsk::Whole => String::new(),
    };
    format!("range not satisfiable: requested {asked}, size {size}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(header: &str) -> RangeAsk {
        parse_range(header).expect("a readable range header")
    }

    #[test]
    fn no_header_or_another_unit_asks_for_the_whole_value() {
        assert_eq!(
            parse_range(""),
            Err(RangeHeaderError::Invalid {
                header: String::new()
            })
        );
        assert_eq!(ask("items=0-10"), RangeAsk::Whole);
        assert_eq!(ask("seconds=1-2"), RangeAsk::Whole);
    }

    #[test]
    fn a_bytes_range_that_cannot_be_read_is_refused_with_its_header() {
        for header in [
            "bytes=abc-def",
            "bytes=-",
            "bytes=",
            "bytes=1",
            "bytes=0-1,3-4",
            "bytes=-0",
            "bytes=5-1",
            "bytes=0-1-2",
            "0-10",
            "=0-10",
        ] {
            assert_eq!(
                parse_range(header),
                Err(RangeHeaderError::Invalid {
                    header: header.to_owned()
                }),
                "header {header:?}"
            );
        }
    }

    #[test]
    fn the_three_range_forms_are_read() {
        assert_eq!(
            ask("bytes=0-1023"),
            RangeAsk::Bytes(ByteRange::From {
                first: 0,
                last: Some(1023)
            })
        );
        assert_eq!(
            ask("bytes=307200-"),
            RangeAsk::Bytes(ByteRange::From {
                first: 307200,
                last: None
            })
        );
        assert_eq!(
            ask("bytes=-1024"),
            RangeAsk::Bytes(ByteRange::Suffix { len: 1024 })
        );
        assert_eq!(
            ask("Bytes=5-5"),
            RangeAsk::Bytes(ByteRange::From {
                first: 5,
                last: Some(5)
            })
        );
    }

    #[test]
    fn a_range_over_a_value_is_served_or_refused() {
        let size = 307_200;
        assert_eq!(resolve_range(RangeAsk::Whole, size), RangeAnswer::Whole);
        assert_eq!(
            resolve_range(ask("bytes=0-1023"), size),
            RangeAnswer::Partial {
                first: 0,
                last: 1023
            }
        );
        assert_eq!(
            resolve_range(ask("bytes=-1024"), size),
            RangeAnswer::Partial {
                first: 306_176,
                last: 307_199
            }
        );
        assert_eq!(
            resolve_range(ask("bytes=307200-"), size),
            RangeAnswer::Unsatisfiable
        );
        assert_eq!(
            resolve_range(ask("bytes=999999-1000000"), size),
            RangeAnswer::Unsatisfiable
        );
        // Inside the value and ending past it is served to the end.
        assert_eq!(
            resolve_range(ask("bytes=307100-999999"), size),
            RangeAnswer::Partial {
                first: 307_100,
                last: 307_199
            }
        );
        assert_eq!(
            resolve_range(ask("bytes=307199-"), size),
            RangeAnswer::Partial {
                first: 307_199,
                last: 307_199
            }
        );
        // A suffix longer than the value is the whole value, not a refusal.
        assert_eq!(
            resolve_range(ask("bytes=-4294967296"), size),
            RangeAnswer::Partial {
                first: 0,
                last: 307_199
            }
        );
    }

    #[test]
    fn the_empty_value_answers_every_range_whole() {
        for header in ["bytes=0-0", "bytes=0-", "bytes=-1", "bytes=5-9"] {
            assert_eq!(
                resolve_range(ask(header), 0),
                RangeAnswer::Whole,
                "header {header:?}"
            );
        }
    }

    #[test]
    fn the_416_message_names_the_range_asked_and_the_size() {
        assert_eq!(
            unsatisfiable_message(ask("bytes=307200-"), 307_200),
            "range not satisfiable: requested 307200-, size 307200"
        );
        assert_eq!(
            unsatisfiable_message(ask("bytes=131100-"), 131_100),
            "range not satisfiable: requested 131100-, size 131100"
        );
        assert_eq!(
            unsatisfiable_message(ask("bytes=10-20"), 5),
            "range not satisfiable: requested 10-20, size 5"
        );
        assert_eq!(
            unsatisfiable_message(ask("bytes=-4"), 0),
            "range not satisfiable: requested -4, size 0"
        );
    }
}
