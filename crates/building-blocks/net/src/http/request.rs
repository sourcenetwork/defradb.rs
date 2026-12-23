//! One request being built.

use std::fmt::Display;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use http_body::Frame;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full};
use serde::Serialize;
use url::Url;

use super::{Client, Error, Response};

/// A body that is sent as its stream yields it.
type BodyStream = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

/// The body hyper sends: whole bytes or a stream.
pub(crate) type HyperBody = UnsyncBoxBody<Bytes, io::Error>;

/// What a request sends.
pub(crate) enum Body {
    /// Bytes held whole, which a redirect or a retry can send again.
    Whole(Bytes),
    /// Bytes sent as they come, once.
    Stream(BodyStream),
}

impl Body {
    /// Whether the body can be sent again.
    pub(crate) fn is_whole(&self) -> bool {
        matches!(self, Self::Whole(_))
    }

    /// The body as hyper sends it. A stream is taken, leaving an empty body:
    /// it is sent once.
    pub(crate) fn take(&mut self) -> HyperBody {
        match self {
            Self::Whole(bytes) => {
                UnsyncBoxBody::new(Full::new(bytes.clone()).map_err(|never| match never {}))
            }
            Self::Stream(_) => match std::mem::replace(self, Self::Whole(Bytes::new())) {
                Self::Stream(stream) => UnsyncBoxBody::new(Streamed(stream)),
                Self::Whole(_) => unreachable!("the body was a stream"),
            },
        }
    }
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Whole(bytes) => f.debug_tuple("Whole").field(&bytes.len()).finish(),
            Self::Stream(_) => f.write_str("Stream"),
        }
    }
}

/// A [`BodyStream`] as an HTTP body: each item a data frame.
struct Streamed(BodyStream);

impl http_body::Body for Streamed {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        self.0
            .as_mut()
            .poll_next(cx)
            .map(|item| item.map(|piece| piece.map(Frame::data)))
    }
}

/// What a request is made of.
#[derive(Debug)]
pub(crate) struct Parts {
    pub(crate) method: Method,
    pub(crate) url: Url,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Body,
    pub(crate) timeout: Option<Duration>,
}

impl Parts {
    pub(crate) fn new(method: Method, url: Url) -> Self {
        Self {
            method,
            url,
            headers: HeaderMap::new(),
            body: Body::Whole(Bytes::new()),
            timeout: None,
        }
    }

    /// A copy of these parts, or `None` when the body streams: a stream is
    /// sent once.
    pub(crate) fn try_clone(&self) -> Option<Self> {
        let Body::Whole(body) = &self.body else {
            return None;
        };
        Some(Self {
            method: self.method.clone(),
            url: self.url.clone(),
            headers: self.headers.clone(),
            body: Body::Whole(body.clone()),
            timeout: self.timeout,
        })
    }
}

#[derive(Clone)]
enum BuildError {
    Message(String),
    Form(Arc<serde_urlencoded::ser::Error>),
}

impl From<BuildError> for Error {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::Message(message) => Self::Builder(message),
            BuildError::Form(source) => Self::Form(source),
        }
    }
}

/// A request being built. The first invalid part is kept and returned by
/// [`send`](Self::send).
pub struct RequestBuilder {
    client: Client,
    parts: Result<Parts, BuildError>,
}

impl RequestBuilder {
    pub(crate) fn new(client: Client, parts: crate::Result<Parts>) -> Self {
        Self {
            client,
            parts: parts.map_err(|error| BuildError::Message(error.to_string())),
        }
    }

    fn map(mut self, change: impl MapCallback) -> Self {
        if let Ok(parts) = &mut self.parts {
            if let Err(error) = change(parts) {
                self.parts = Err(error);
            }
        }
        self
    }

    pub fn header<K, V>(self, name: K, value: V) -> Self
    where
        HeaderName: TryFrom<K>,
        <HeaderName as TryFrom<K>>::Error: Display,
        HeaderValue: TryFrom<V>,
        <HeaderValue as TryFrom<V>>::Error: Display,
    {
        self.map(|parts| {
            let name = HeaderName::try_from(name)
                .map_err(|error| BuildError::Message(error.to_string()))?;
            let value = HeaderValue::try_from(value)
                .map_err(|error| BuildError::Message(error.to_string()))?;
            parts.headers.append(name, value);
            Ok(())
        })
    }

    /// Adds every header of `headers`, replacing a header of the same name.
    pub fn headers(self, headers: HeaderMap) -> Self {
        self.map(|parts| {
            parts.headers.extend(headers);
            Ok(())
        })
    }

    pub fn bearer_auth<T>(self, token: T) -> Self
    where
        T: Display,
    {
        self.map(|parts| {
            let mut value = HeaderValue::try_from(format!("Bearer {token}"))
                .map_err(|error| BuildError::Message(error.to_string()))?;
            value.set_sensitive(true);
            parts.headers.insert(AUTHORIZATION, value);
            Ok(())
        })
    }

    /// `value` as a JSON body, with its content type.
    pub fn json<T>(self, value: &T) -> Self
    where
        T: Serialize + ?Sized,
    {
        self.map(|parts| {
            parts.body = Body::Whole(
                serde_json::to_vec(value)
                    .map_err(|error| BuildError::Message(error.to_string()))?
                    .into(),
            );
            if !parts.headers.contains_key(CONTENT_TYPE) {
                parts
                    .headers
                    .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            }
            Ok(())
        })
    }

    /// `value` as a URL-encoded form body, with its content type.
    pub fn form<T>(self, value: &T) -> Self
    where
        T: Serialize + ?Sized,
    {
        self.map(|parts| {
            parts.body = Body::Whole(
                serde_urlencoded::to_string(value)
                    .map_err(|error| BuildError::Form(Arc::new(error)))?
                    .into(),
            );
            if !parts.headers.contains_key(CONTENT_TYPE) {
                parts.headers.insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static("application/x-www-form-urlencoded"),
                );
            }
            Ok(())
        })
    }

    pub fn body(self, body: impl Into<Bytes>) -> Self {
        self.map(|parts| {
            parts.body = Body::Whole(body.into());
            Ok(())
        })
    }

    /// `stream` as the body, sent as it yields, in pieces. A streamed request
    /// is sent once: [`try_clone`](Self::try_clone) gives `None`, and a
    /// redirect answering it is returned rather than followed. Its length is
    /// what a `Content-Length` header says, or else it is sent chunked.
    pub fn body_stream<S>(self, stream: S) -> Self
    where
        S: Stream<Item = io::Result<Bytes>> + Send + 'static,
    {
        self.map(|parts| {
            parts.body = Body::Stream(Box::pin(stream));
            Ok(())
        })
    }

    /// Appends `query` to the URL's query string.
    pub fn query<T>(self, query: &T) -> Self
    where
        T: Serialize + ?Sized,
    {
        self.map(|parts| {
            let encoded = serde_urlencoded::to_string(query)
                .map_err(|error| BuildError::Message(error.to_string()))?;
            if !encoded.is_empty() {
                let joined = match parts.url.query() {
                    Some(existing) if !existing.is_empty() => format!("{existing}&{encoded}"),
                    _ => encoded,
                };
                parts.url.set_query(Some(&joined));
            }
            Ok(())
        })
    }

    /// This request's time limit, from connecting to the end of the
    /// response body, in place of the client's.
    pub fn timeout(self, limit: Duration) -> Self {
        self.map(|parts| {
            parts.timeout = Some(limit);
            Ok(())
        })
    }

    /// A copy of this request, to send again; `None` when its body streams.
    pub fn try_clone(&self) -> Option<Self> {
        let parts = match &self.parts {
            Ok(parts) => Ok(parts.try_clone()?),
            Err(error) => Err(error.clone()),
        };
        Some(Self {
            client: self.client.clone(),
            parts,
        })
    }

    pub async fn send(self) -> crate::Result<Response> {
        let parts = self.parts.map_err(Error::from)?;
        Ok(self.client.execute(parts).await?)
    }
}

trait MapCallback: FnOnce(&mut Parts) -> Result<(), BuildError> {}

impl<CallbackImplementation> MapCallback for CallbackImplementation where
    CallbackImplementation: FnOnce(&mut Parts) -> Result<(), BuildError> + ?Sized
{
}
