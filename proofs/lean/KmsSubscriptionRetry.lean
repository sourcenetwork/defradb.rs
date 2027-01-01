-- A topic remembers success. Failure cannot erase it, and shutdown admits no attempt.
-- Rust: crates/database/p2p/src/kms/pubsub_transport.rs retry_subscriptions and start_subscription_retry.
namespace KmsSubscriptionRetry
-- A successful join is remembered together with any previous success.
def remember (joined success : Bool) : Bool := joined || success
-- Confirmed topics remain confirmed even if a later attempt fails.
theorem confirmed_stays (success : Bool) : remember true success = true := by
  cases success <;> rfl
-- Only unconfirmed topics in a running service may be attempted.
def attempt (stopped joined : Bool) : Bool := !stopped && !joined
-- A stopped service performs no more attempts.
theorem stopped_never_attempts (joined : Bool) : attempt true joined = false := by
  cases joined <;> rfl
-- A confirmed topic is not subscribed again.
theorem confirmed_never_attempts (stopped : Bool) : attempt stopped true = false := by
  cases stopped <;> rfl
end KmsSubscriptionRetry
