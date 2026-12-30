//! Executable lens fixtures for the engine and its consumers.

use crate::LensModule;

/// A forward-only lens that passes every document through unchanged.
pub fn identity_module() -> LensModule {
    LensModule::from_bytes(IDENTITY_PASSTHROUGH_WASM.to_vec())
}

/// Imports `lens::next`; `alloc` returns one in-bounds scratch offset and
/// `transform` returns the next input record, so the module passes every
/// document through the real host path.
pub(crate) const IDENTITY_PASSTHROUGH_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
    0x01, 0x0a, 0x02, 0x60, 0x00, 0x01, 0x7f, 0x60, 0x01, 0x7f, 0x01, 0x7f, // types
    0x02, 0x0d, 0x01, 0x04, b'l', b'e', b'n', b's', 0x04, b'n', b'e', b'x', b't', 0x00,
    0x00, // import lens.next
    0x03, 0x03, 0x02, 0x01, 0x00, // alloc and transform functions
    0x05, 0x03, 0x01, 0x00, 0x01, // one-page memory
    0x07, 0x1e, 0x03, 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x05, b'a', b'l', b'l',
    b'o', b'c', 0x00, 0x01, 0x09, b't', b'r', b'a', b'n', b's', b'f', b'o', b'r', b'm', 0x00,
    0x02, // exports
    0x0a, 0x0c, 0x02, 0x05, 0x00, 0x41, 0x80, 0x08, 0x0b, 0x04, 0x00, 0x10, 0x00,
    0x0b, // code: alloc returns 1024; transform calls lens.next
];
