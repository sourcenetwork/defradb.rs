// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The body every `rust_wasm32_scope_*` lens shares: each document passes
//! through unchanged, and the lens declares its scope through the
//! `shared_state` export [`scope_lens!`] defines.
//!
//! The output record is written here rather than by `lens_sdk::next`:
//! lens_sdk 0.8.1's `try_to_mem` returns a pointer into a `Vec` it drops
//! before returning, so the allocator's free-list bookkeeping can overwrite
//! the record before the host reads it (sourcenetwork/lens#166).

use std::cell::RefCell;

pub use lens_sdk;
pub use serde_json::Value;

/// Why a passthrough lens failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The input document could not be read.
    #[error("{0}")]
    Input(#[from] lens_sdk::error::Error),
    /// The output document could not be serialized.
    #[error("{0}")]
    Output(#[from] serde_json::Error),
}

/// What a passthrough lens returns.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The `next` function a lens module imports from its host.
pub type HostNext = unsafe extern "C" fn() -> *mut u8;

thread_local! {
    /// The record the last `transform` call returned. The host reads it
    /// before it calls `transform` again, so the next call may drop it.
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Pulls the next input document from the host and returns a pointer to the
/// record holding it unchanged: a JSON document, a nil, the end of the
/// stream, or an error.
pub fn transform(next: HostNext) -> *mut u8 {
    match passthrough(next) {
        Ok(record) => hold(record),
        Err(e) => hold(encode(lens_sdk::ERROR_TYPE_ID, e.to_string().as_bytes())),
    }
}

fn passthrough(next: HostNext) -> Result<Vec<u8>> {
    // SAFETY: `next` is the host's import, which returns a transport record
    // the module owns and `try_from_mem` frees.
    let input = unsafe { lens_sdk::try_from_mem::<Value>(next())? };
    Ok(match input {
        lens_sdk::StreamOption::Some(doc) => {
            encode(lens_sdk::JSON_TYPE_ID, &serde_json::to_vec(&doc)?)
        }
        lens_sdk::StreamOption::None => vec![lens_sdk::NIL_TYPE_ID as u8],
        lens_sdk::StreamOption::EndOfStream => vec![lens_sdk::EOS_TYPE_ID as u8],
    })
}

/// A `[type_id][len: u32 LE][bytes]` transport record.
fn encode(type_id: i8, bytes: &[u8]) -> Vec<u8> {
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    let mut record = Vec::with_capacity(5 + bytes.len());
    record.push(type_id as u8);
    record.extend_from_slice(&len.to_le_bytes());
    record.extend_from_slice(bytes);
    record
}

/// Keeps `record` alive until the next call and returns its address.
fn hold(record: Vec<u8>) -> *mut u8 {
    OUTPUT.with(|held| {
        let mut held = held.borrow_mut();
        *held = record;
        held.as_mut_ptr()
    })
}

/// Defines a passthrough lens whose `shared_state` export returns
/// `$shared_state`.
#[macro_export]
macro_rules! scope_lens {
    ($shared_state:expr) => {
        $crate::lens_sdk::define_alloc!();
        $crate::lens_sdk::define_next!();

        #[unsafe(no_mangle)]
        pub extern "C" fn transform() -> *mut u8 {
            $crate::transform(next)
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn shared_state() -> i32 {
            $shared_state
        }
    };
}
