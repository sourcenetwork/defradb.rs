// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A passthrough lens that declares `shared_state` Fn (2) and exports `group`.

include!("../../scope_passthrough.rs");

#[unsafe(no_mangle)]
pub extern "C" fn shared_state() -> i32 {
    2
}

/// Returns its input unchanged: only its presence is checked so far.
#[unsafe(no_mangle)]
pub extern "C" fn group(input: *mut u8) -> *mut u8 {
    input
}
