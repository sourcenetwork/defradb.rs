//! A future constructed on the worker that will run it.

/// Builds one future. The caller supplies its placement and Send bounds.
pub trait TaskFactory: FnOnce() -> Self::Future {
    type Future: std::future::Future;
}

impl<Factory, Future> TaskFactory for Factory
where
    Factory: FnOnce() -> Future + ?Sized,
    Future: std::future::Future,
{
    type Future = Future;
}
