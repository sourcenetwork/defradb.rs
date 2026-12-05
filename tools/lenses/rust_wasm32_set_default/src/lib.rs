use lens_sdk::StreamOption;
use lens_sdk::error::LensError;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{PoisonError, RwLock, RwLockReadGuard};

lens_sdk::define!(PARAMETERS: Parameters, sdk_transform, sdk_inverse);

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}")]
    ParametersLock(#[from] PoisonError<RwLockReadGuard<'static, Option<Parameters>>>),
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

#[cfg_attr(
    dylint_lib = "defra_code_shape",
    expect(
        erased_error_signature,
        reason = "lens_sdk::next requires this exact boxed-error callback signature"
    )
)]
fn sdk_inverse(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Row>>>,
) -> std::result::Result<StreamOption<Row>, Box<dyn std::error::Error>> {
    try_inverse(iter).map_err(Into::into)
}

#[derive(Deserialize, Clone)]
pub struct Parameters {
    pub dst: String,
    pub value: serde_json::Value,
}

static PARAMETERS: RwLock<Option<Parameters>> = RwLock::new(None);

fn try_transform(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Row>>>,
) -> Result<StreamOption<Row>> {
    let params = PARAMETERS
        .read()?
        .clone()
        .ok_or(LensError::ParametersNotSetError)?;

    for item in iter {
        let mut input = match item? {
            Some(v) => v,
            None => return Ok(StreamOption::None),
        };

        input.insert(params.dst, params.value.clone());

        return Ok(StreamOption::Some(input));
    }

    Ok(StreamOption::EndOfStream)
}

fn try_inverse(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Row>>>,
) -> Result<StreamOption<Row>> {
    let params = PARAMETERS
        .read()?
        .clone()
        .ok_or(LensError::ParametersNotSetError)?;

    for item in iter {
        let mut input = match item? {
            Some(v) => v,
            None => return Ok(StreamOption::None),
        };

        input.remove(&params.dst);

        return Ok(StreamOption::Some(input));
    }

    Ok(StreamOption::EndOfStream)
}
