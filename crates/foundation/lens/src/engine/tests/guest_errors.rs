//! A guest returns records from its own memory, not errors made by the test.

use futures::executor::block_on;
use futures::StreamExt;
use serde_json::json;
use wasmtime::Module;

use super::{one_doc, CompiledModule, Error, LensEngine, Pipeline, ThreadTicks};

// Byte zero is nil. The data segment contains three consecutive records:
// -1 with the eight bytes of `rejected`, JSON with `{"n":7}`, and EOS.
const NIL: u8 = 0;
const REJECTED: u8 = 1;
const DOCUMENT: u8 = 14;
const END: u8 = 26;

/// `set_param` returns `setup`; `transform` returns `first` and then EOS.
/// The host writes the parameters at 1024, away from the guest's records.
fn guest(engine: &LensEngine, setup: u8, first: u8) -> Pipeline {
    let wasm = [
        0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
        1, 10, 2, 0x60, 0, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f, // types
        3, 4, 3, 1, 1, 0, // functions: alloc, set_param, transform
        5, 3, 1, 0, 1, // one page of memory
        6, 6, 1, 0x7f, 1, 0x41, first, 0x0b, // mutable result pointer
        7, 42, 4, // exports
        6, b'm', b'e', b'm', b'o', b'r', b'y', 2, 0, 5, b'a', b'l', b'l', b'o', b'c', 0, 0, 9,
        b's', b'e', b't', b'_', b'p', b'a', b'r', b'a', b'm', 0, 1, 9, b't', b'r', b'a', b'n',
        b's', b'f', b'o', b'r', b'm', 0, 2, 10, 21, 3, // code
        5, 0, 0x41, 0x80, 8, 0x0b, // alloc: 1024
        4, 0, 0x41, setup, 0x0b, // set_param: configured record
        8, 0, 0x23, 0, 0x41, END, 0x24, 0, 0x0b, // transform: read pointer, replace with EOS
        11, 32, 1, 0, 0x41, REJECTED, 0x0b, 26, // data segment at offset one
        0xff, 8, 0, 0, 0, b'r', b'e', b'j', b'e', b'c', b't', b'e', b'd', 1, 7, 0, 0, 0, b'{',
        b'"', b'n', b'"', b':', b'7', b'}', 127,
    ];
    let module = Module::new(engine.engine(), wasm).unwrap();
    let pre = engine.prepare(&module).unwrap();
    Pipeline::from(vec![CompiledModule::new(
        pre,
        Some(br#"{"n":7}"#.to_vec()),
        false,
    )])
}

#[test]
fn a_guest_error_ends_the_call_at_setup_or_transform() {
    let engine = LensEngine::new(None, &ThreadTicks).unwrap();
    // If the setup refusal were ignored, transform would emit a document.
    for (setup, first) in [(REJECTED, DOCUMENT), (NIL, REJECTED)] {
        let mut call = engine.call(guest(&engine, setup, first), one_doc(), false, None);
        let error = block_on(call.next()).unwrap().unwrap_err();
        assert!(
            matches!(error, Error::WasmExecution(ref msg) if msg == "WASM error: rejected"),
            "{error:?}"
        );
        assert!(block_on(call.next()).is_none());
    }
}

#[test]
fn a_guest_document_and_end_marker_are_not_errors() {
    let engine = LensEngine::new(None, &ThreadTicks).unwrap();
    let mut call = engine.call(guest(&engine, NIL, DOCUMENT), one_doc(), false, None);
    assert_eq!(block_on(call.next()).unwrap().unwrap(), json!({"n":7}));
    assert!(block_on(call.next()).is_none());

    let mut empty = engine.call(guest(&engine, NIL, END), one_doc(), false, None);
    assert!(block_on(empty.next()).is_none());
}
