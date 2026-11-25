use std::cell::{BorrowError, BorrowMutError, Ref, RefCell, RefMut};

use lens_sdk::error::LensError;
use lens_sdk::StreamOption;
use serde::Deserialize;

lens_sdk::define!(PARAMETERS: Parameters, sdk_transform, sdk_inverse);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Parameters(#[from] BorrowError),
    #[error(transparent)]
    Lens(#[from] LensError),
    #[error(transparent)]
    Sdk(#[from] lens_sdk::error::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg_attr(
    dylint_lib = "defra_code_shape",
    expect(
        erased_error_signature,
        reason = "lens_sdk::next requires this exact boxed-error callback signature"
    )
)]
fn sdk_transform(
    rows: &mut dyn Iterator<Item = lens_sdk::Result<Option<Row>>>,
) -> std::result::Result<StreamOption<Row>, Box<dyn std::error::Error>> {
    try_transform(rows).map_err(Into::into)
}

#[cfg_attr(
    dylint_lib = "defra_code_shape",
    expect(
        erased_error_signature,
        reason = "lens_sdk::next requires this exact boxed-error callback signature"
    )
)]
fn sdk_inverse(
    rows: &mut dyn Iterator<Item = lens_sdk::Result<Option<Row>>>,
) -> std::result::Result<StreamOption<Row>, Box<dyn std::error::Error>> {
    try_inverse(rows).map_err(Into::into)
}

#[derive(Deserialize, Clone)]
pub struct Parameters {
    pub dst: String,
    pub value: serde_json::Value,
}

type Row = serde_json::Map<String, serde_json::Value>;

/// The parameter slot the `lens_sdk` macros expect: `read()` and `write()` returning a `Result`.
struct ParameterSlot(RefCell<Option<Parameters>>);

// SAFETY: a wasm lens guest runs on a single thread, so the slot is never shared across threads.
unsafe impl Sync for ParameterSlot {}

impl ParameterSlot {
    fn read(&self) -> std::result::Result<Ref<'_, Option<Parameters>>, BorrowError> {
        self.0.try_borrow()
    }

    fn write(&self) -> std::result::Result<RefMut<'_, Option<Parameters>>, BorrowMutError> {
        self.0.try_borrow_mut()
    }
}

static PARAMETERS: ParameterSlot = ParameterSlot(RefCell::new(None));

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
