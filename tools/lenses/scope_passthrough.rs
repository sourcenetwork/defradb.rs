// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The body every `rust_wasm32_scope_*` lens includes: each document passes
// through unchanged, and each crate adds the `shared_state` (and `group`)
// exports it declares its scope with.

use lens_sdk::StreamOption;
use serde_json::Value;

lens_sdk::define_alloc!();
lens_sdk::define_next!();
lens_sdk::define_transform!(sdk_transform);

#[cfg_attr(
    dylint_lib = "defra_code_shape",
    expect(
        erased_error_signature,
        reason = "lens_sdk::next requires this exact boxed-error callback signature"
    )
)]
fn sdk_transform(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Value>>>,
) -> std::result::Result<StreamOption<Value>, Box<dyn std::error::Error>> {
    match iter.next() {
        Some(item) => Ok(match item? {
            Some(doc) => StreamOption::Some(doc),
            None => StreamOption::None,
        }),
        None => Ok(StreamOption::EndOfStream),
    }
}
