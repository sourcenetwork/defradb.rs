//! Which create of an object counts, for an operation that relies on it.
//!
//! An object is bound to its creator (`binding`), and a create its binding
//! does not admit is refused, so it never counts. The creator may sign two
//! creates of one object with different causal pasts; they count as one: the
//! object exists for an operation when any create of it in that operation's
//! causal past counts, so the object is valid if either create is and final
//! if either is. This is the only reading that keeps a final create from
//! becoming void.

use crate::{Domain, Log, Result};

/// Whether some create of `object` in the causal past of `at` satisfies
/// `counts`.
pub(crate) fn any_create_before<D, F>(
    log: &Log<D>,
    object: &D::Object,
    at: usize,
    mut counts: F,
) -> Result<bool>
where
    D: Domain,
    F: FnMut(usize) -> Result<bool>,
{
    for &create in log.creates_of(object) {
        if log.precedes(create, at) && counts(create)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether some create of `object` satisfies `counts`, wherever it is.
pub(crate) fn any_create<D, F>(log: &Log<D>, object: &D::Object, mut counts: F) -> Result<bool>
where
    D: Domain,
    F: FnMut(usize) -> Result<bool>,
{
    for &create in log.creates_of(object) {
        if counts(create)? {
            return Ok(true);
        }
    }
    Ok(false)
}
