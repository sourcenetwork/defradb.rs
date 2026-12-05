// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use lens_sdk::StreamOption;
use lens_sdk::error::LensError;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

lens_sdk::define!(PARAMETERS: Parameters, sdk_transform);

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}")]
    ParametersLock(#[from] PoisonError<RwLockReadGuard<'static, Option<Parameters>>>),
    #[error("{0}")]
    IndexRead(#[from] PoisonError<RwLockReadGuard<'static, usize>>),
    #[error("{0}")]
    IndexWrite(#[from] PoisonError<RwLockWriteGuard<'static, usize>>),
    #[error("{0}")]
    Lens(#[from] LensError),
    #[error("{0}")]
    Input(#[from] lens_sdk::error::Error),
}

type Result<T, E = Error> = std::result::Result<T, E>;
type Row = HashMap<String, serde_json::Value>;

#[cfg_attr(
    dylint_lib = "defra_code_shape",
    expect(
        erased_error_signature,
        reason = "lens_sdk::next requires this exact boxed-error callback signature"
    )
)]
fn sdk_transform(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Row>>>,
) -> std::result::Result<StreamOption<Row>, Box<dyn std::error::Error>> {
    try_transform(iter).map_err(Into::into)
}

#[derive(Deserialize, Clone)]
pub struct Parameters {
    pub values: Vec<HashMap<String, serde_json::Value>>,
}

static PARAMETERS: RwLock<Option<Parameters>> = RwLock::new(None);
static PARAM_INDEX: RwLock<usize> = RwLock::new(0);

fn try_transform(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Row>>>,
) -> Result<StreamOption<Row>> {
    let params = PARAMETERS
        .read()?
        .clone()
        .ok_or(LensError::ParametersNotSetError)?;

    let param_index = PARAM_INDEX.read()?.clone();

    if param_index < params.values.len() {
        let result = &params.values[param_index];

        let mut dst = PARAM_INDEX.write()?;
        *dst = param_index + 1;

        return Ok(StreamOption::Some(result.clone()));
    }

    for item in iter {
        let input = match item? {
            Some(v) => v,
            None => return Ok(StreamOption::None),
        };

        return Ok(StreamOption::Some(input));
    }

    Ok(StreamOption::EndOfStream)
}
