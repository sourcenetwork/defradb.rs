//! Conditional Send + Sync bounds for cross-platform compatibility.
//!
//! On native targets, these require Send + Sync (multi-threaded).
//! On wasm32, these are no-ops (single-threaded).

use std::future::Future;
use std::pin::Pin;

#[cfg(not(target_arch = "wasm32"))]
mod inner {
    pub trait MaybeSend: Send {}
    impl<T> MaybeSend for T where T: Send + ?Sized {}

    pub trait MaybeSync: Sync {}
    impl<T> MaybeSync for T where T: Sync + ?Sized {}

    pub trait MaybeSendSync: Send + Sync {}
    impl<T> MaybeSendSync for T where T: Send + Sync + ?Sized {}
}

#[cfg(target_arch = "wasm32")]
mod inner {
    pub trait MaybeSend {}
    impl<T> MaybeSend for T where T: ?Sized {}

    pub trait MaybeSync {}
    impl<T> MaybeSync for T where T: ?Sized {}

    pub trait MaybeSendSync {}
    impl<T> MaybeSendSync for T where T: ?Sized {}
}

pub use inner::{MaybeSend, MaybeSendSync, MaybeSync};

/// A boxed future that is Send on native targets but not on wasm32.
#[cfg(not(target_arch = "wasm32"))]
pub type MaybeBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A boxed future that is Send on native targets but not on wasm32.
#[cfg(target_arch = "wasm32")]
pub type MaybeBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
