// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A passthrough lens whose `shared_state` returns 3, which names no scope.

include!("../../scope_passthrough.rs");

#[unsafe(no_mangle)]
pub extern "C" fn shared_state() -> i32 {
    3
}
