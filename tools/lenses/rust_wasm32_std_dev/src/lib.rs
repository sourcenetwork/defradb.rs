use lens_sdk::StreamOption;
use lens_sdk::error::LensError;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::{PoisonError, RwLock, RwLockReadGuard};

lens_sdk::define!(PARAMETERS: Parameters, sdk_transform);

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
    try_transform(iter).map_err(Into::into)
}

#[derive(Deserialize, Clone)]
pub struct Parameters {
    pub src: String,
    pub dst: String,
}

static PARAMETERS: RwLock<Option<Parameters>> = RwLock::new(None);

fn try_transform(
    iter: &mut dyn Iterator<Item = lens_sdk::Result<Option<Value>>>,
) -> Result<StreamOption<Value>> {
    let params = PARAMETERS
        .read()?
        .clone()
        .ok_or(LensError::ParametersNotSetError)?;

    let mut values = Vec::<f64>::new();
    for item in iter {
        let mut input = match item? {
            Some(v) => v,
            None => break,
        };

        let value = input.get_mut(&params.src).unwrap().clone();

        values.push(value.as_u64().unwrap() as f64);
    }

    if values.len() == 0 {
        return Ok(StreamOption::EndOfStream);
    }

    let mut sum = 0f64;
    let count = values.len() as f64;
    for v in &values {
        sum = sum + v;
    }

    let mean = sum / count;

    let mut sum_dev = 0f64;
    for v in &values {
        let dev = v - mean;
        let dev_sqd = dev * dev;
        sum_dev = sum_dev + dev_sqd;
    }

    let variance = sum_dev / count;
    let std_dev = variance.sqrt();

    let mut result = Map::new();
    result.insert(params.dst, Value::from(std_dev));

    Ok(StreamOption::Some(Value::Object(result)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_try_transform_pass() {
        let src_f = "SRC".to_string();
        let mut ptr = PARAMETERS.write().unwrap();
        *ptr = Some(Parameters {
            src: src_f.clone(),
            dst: "DST".to_string(),
        });
        drop(ptr);

        let mut input_doc_1 = Map::new();
        input_doc_1.insert(src_f.clone(), Value::from(10));
        let mut input_doc_2 = Map::new();
        input_doc_2.insert(src_f.clone(), Value::from(14));

        let input = [
            Ok(Some(Value::Object(input_doc_1))),
            Ok(Some(Value::Object(input_doc_2))),
        ];

        let mut it = input.into_iter();

        let result = try_transform(&mut it).unwrap();

        let mut expected_result = Map::new();
        expected_result.insert("DST".to_string(), Value::from(2f64));

        assert_eq!(
            result,
            StreamOption::Some(Value::Object(expected_result.clone())),
        );

        let result_2 = try_transform(&mut it).unwrap();
        assert_eq!(result_2, StreamOption::EndOfStream,);
    }
}
