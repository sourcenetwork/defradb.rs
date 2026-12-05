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

#[cfg(not(target_arch = "wasm32"))]
pub type MaybeBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[cfg(target_arch = "wasm32")]
pub type MaybeBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
