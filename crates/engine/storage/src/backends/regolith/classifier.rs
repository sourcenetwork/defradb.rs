//! The store's key classes, declared to regolith's commit validator.
//!
//! The class of every family is declared once, in `families`: blocks and
//! pieces are content addressed under the shape of key their family names, the
//! arrival journal is a log, and every other key is ordinary. A content
//! addressed key that does not have its family's shape names no bytes, so it
//! stays ordinary. A head set is one ordinary key: a merge into it is blind at
//! every class, and it is read with `get_parts(key, &[])`, which validates
//! nothing. A key a family does not recognise, or one cut short or malformed,
//! stays ordinary.

use regolith::{KeyClass, KeyClassifier};

use super::families::{self, Class};

pub(super) struct DefraKeyClassifier;

impl KeyClassifier for DefraKeyClassifier {
    fn classify(&self, key: &[u8]) -> KeyClass {
        let Some(family) = families::family_of(key) else {
            return KeyClass::Ordinary;
        };
        match family.class() {
            Class::Ordinary => KeyClass::Ordinary,
            Class::ContentAddressed(shape) if shape.matches(family.rest(key)) => {
                KeyClass::ContentAddressed
            }
            Class::ContentAddressed(_) => KeyClass::Ordinary,
            Class::Log => KeyClass::Log,
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
