//! Type-erased response token carried by [`crate::transport::TransportEvent`].

use std::any::{Any, TypeId};
use std::fmt;

use crate::error::{Error, Result};

/// Type-erased response token carried by [`crate::transport::TransportEvent<DynResponseToken>`].
///
/// Retains ownership of the concrete transport token by value so replying
/// spends it without extra copying and dropping it unspent runs the concrete
/// token's `Drop` implementation (for example, `PincResponseToken` sending
/// `Command::DropReply`).
pub struct DynResponseToken(Box<dyn Any + Send + 'static>);

impl DynResponseToken {
    /// Erase a concrete response token without double-boxing an existing
    /// [`DynResponseToken`].
    pub fn new<R>(token: R) -> Self
    where
        R: Send + 'static,
    {
        let boxed: Box<dyn Any + Send + 'static> = Box::new(token);
        match boxed.downcast::<Self>() {
            Ok(existing) => *existing,
            Err(boxed) => Self(boxed),
        }
    }

    /// Recover the concrete response token by value.
    pub fn into_inner<R>(self) -> Result<R>
    where
        R: 'static,
    {
        if TypeId::of::<R>() == TypeId::of::<Self>() {
            let boxed: Box<dyn Any> = Box::new(self);
            return boxed.downcast::<R>().map(|value| *value).map_err(|_| {
                Error::ResponseTokenMismatch {
                    expected: std::any::type_name::<R>(),
                }
            });
        }
        self.0
            .downcast::<R>()
            .map(|boxed| *boxed)
            .map_err(|_| Error::ResponseTokenMismatch {
                expected: std::any::type_name::<R>(),
            })
    }
}

impl fmt::Debug for DynResponseToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynResponseToken").finish_non_exhaustive()
    }
}
