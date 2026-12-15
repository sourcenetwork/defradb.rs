//! Which create of an object counts, for an operation that relies on it.
//!
//! An object's ID binds its author, collection and links, so every create of
//! one object agrees on them (`Log::new` refuses one that does not). What the
//! design leaves open is one author signing two creates of an object with
//! different causal pasts. The rules read here are the only ones that keep a
//! final create from becoming void: the object exists for an operation when
//! any create of it in that operation's causal past counts, so the object is
//! valid if either create is and final if either is.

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
