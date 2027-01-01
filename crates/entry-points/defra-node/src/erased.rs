//! Hides a value's type behind a trait object so that its auto traits are
//! proved once, here, instead of structurally in every crate that names the
//! owner in a `Send` or `Sync` bound.

/// A value held behind `dyn`. `Send + Sync` are supertraits, so the trait
/// object carries them by declaration.
trait Held<T>: Send + Sync {
    fn held(&self) -> &T;
    #[cfg(test)]
    fn held_mut(&mut self) -> &mut T;
}

impl<T> Held<T> for T
where
    T: Send + Sync,
{
    fn held(&self) -> &T {
        self
    }
    #[cfg(test)]
    fn held_mut(&mut self) -> &mut T {
        self
    }
}

/// Owns a `T` whose fields the trait solver never walks from outside.
/// Dropping it drops the `T`, fields in declaration order.
pub(crate) struct Erased<T>(Box<dyn Held<T>>);

impl<T> Erased<T>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(value: T) -> Self {
        Self(Box::new(value))
    }
}

impl<T> Erased<T> {
    pub(crate) fn get(&self) -> &T {
        // Through the `dyn`, not the blanket impl on the `Box` itself.
        Held::held(&*self.0)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self) -> &mut T {
        Held::held_mut(&mut *self.0)
    }
}
