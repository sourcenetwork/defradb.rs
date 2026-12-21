// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The body every `rust_wasm32_scope_*` lens shares: each document passes
//! through unchanged, and the lens declares its scope through the
//! `shared_state` export [`scope_lens!`] defines.

pub use lens_sdk;
pub use lens_sdk::StreamOption;
pub use serde_json::Value;

/// Why a passthrough lens failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The input document could not be read.
    #[error("{0}")]
    Input(#[from] lens_sdk::error::Error),
}

/// What a passthrough lens returns.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Yields the next input document unchanged.
pub fn passthrough(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Value>>>,
) -> Result<StreamOption<Value>> {
    match iter.next() {
        Some(item) => Ok(match item? {
            Some(doc) => StreamOption::Some(doc),
            None => StreamOption::None,
        }),
        None => Ok(StreamOption::EndOfStream),
    }
}

/// Defines a passthrough lens whose `shared_state` export returns
/// `$shared_state`.
#[macro_export]
macro_rules! scope_lens {
    ($shared_state:expr) => {
        $crate::lens_sdk::define_alloc!();
        $crate::lens_sdk::define_next!();
        $crate::lens_sdk::define_transform!(sdk_transform);

        #[cfg_attr(
            dylint_lib = "defra_code_shape",
            expect(
                erased_error_signature,
                reason = "lens_sdk::next requires this exact boxed-error callback signature"
            )
        )]
        fn sdk_transform(
            iter: &mut dyn Iterator<Item = $crate::lens_sdk::Result<Option<$crate::Value>>>,
        ) -> std::result::Result<$crate::StreamOption<$crate::Value>, Box<dyn std::error::Error>> {
            $crate::passthrough(iter).map_err(Into::into)
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn shared_state() -> i32 {
            $shared_state
        }
    };
}
