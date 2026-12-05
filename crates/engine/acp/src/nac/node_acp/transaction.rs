//! Typed caller values and refusals over the store's dyn-compatible attempts.

use std::future::Future;
use std::sync::Arc;

use defra_core::thread_bounds::MaybeSend;
use zanzibar::store::{ScopeAttempt, ScopeOutcome, ScopeValue};
use zanzibar::ZanzibarStore;

use super::NodeACP;
use crate::{Error, Result};

/// One caller-owned try on the store's fresh scope.
pub trait ScopeTry<Attempt>: FnMut(Arc<dyn ZanzibarStore>) -> Attempt {}

impl<Callback, Attempt> ScopeTry<Attempt> for Callback where
    Callback: FnMut(Arc<dyn ZanzibarStore>) -> Attempt
{
}

impl<S> NodeACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    /// Runs the store's attempts, retaining the caller's value or refusal.
    pub async fn transact<Value, Refusal, Try, Attempt>(
        &self,
        max_attempts: u32,
        mut attempt: Try,
    ) -> Result<Option<std::result::Result<Value, Refusal>>>
    where
        Value: MaybeSend + 'static,
        Refusal: MaybeSend + 'static,
        Try: ScopeTry<Attempt> + MaybeSend + 'static,
        Attempt: Future<Output = std::result::Result<Value, Refusal>> + MaybeSend + 'static,
    {
        let erased: ScopeAttempt = Box::new(move |store| {
            let future = attempt(store);
            Box::pin(async move {
                future
                    .await
                    .map(|value| Box::new(value) as ScopeValue)
                    .map_err(|refusal| Box::new(refusal) as ScopeValue)
            })
        });
        self.store
            .transact(max_attempts, erased)
            .await
            .map_err(Error::Scope)?
            .map(typed_outcome::<Value, Refusal>)
            .transpose()
    }
}

fn typed_outcome<Value, Refusal>(
    outcome: ScopeOutcome,
) -> Result<std::result::Result<Value, Refusal>>
where
    Value: MaybeSend + 'static,
    Refusal: MaybeSend + 'static,
{
    match outcome {
        Ok(value) => value
            .downcast::<Value>()
            .map(|value| Ok(*value))
            .map_err(|_| Error::ScopeValueType),
        Err(refusal) => refusal
            .downcast::<Refusal>()
            .map(|refusal| Err(*refusal))
            .map_err(|_| Error::ScopeRefusalType),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_values_and_refusals_keep_their_concrete_types() {
        assert_eq!(
            typed_outcome::<u32, String>(Ok(Box::new(7_u32))).unwrap(),
            Ok(7)
        );
        assert_eq!(
            typed_outcome::<u32, String>(Err(Box::new(String::from("refused")))).unwrap(),
            Err(String::from("refused"))
        );
    }

    #[test]
    fn committed_value_and_refusal_mismatches_stay_distinct() {
        let value = typed_outcome::<u32, String>(Ok(Box::new("wrong value"))).unwrap_err();
        assert!(matches!(value, Error::ScopeValueType));
        assert!(!value.is_conflict());
        assert_eq!(value.to_string(), "a NAC write returned an unknown value");
        let refusal = typed_outcome::<u32, String>(Err(Box::new(9_u32))).unwrap_err();
        assert!(matches!(refusal, Error::ScopeRefusalType));
        assert!(!refusal.is_conflict());
        assert_eq!(
            refusal.to_string(),
            "a NAC write refused with an unknown error"
        );
    }
}
