//! Public query helpers keep ownership without changing their carried values.

use std::future::Future;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

#[test]
fn a_deadline_free_completion_keeps_a_non_send_value() {
    let value = Rc::new(17);
    let expected = Rc::clone(&value);
    let mut future = std::pin::pin!(query::runner::within_deadline(
        None,
        std::future::ready(value)
    ));
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(Ok(actual)) = future.as_mut().poll(&mut context) else {
        panic!("a ready value without a deadline must complete");
    };
    assert!(Rc::ptr_eq(&actual, &expected));
}

#[test]
fn a_routing_refusal_retains_its_typed_reason() {
    use query::planner::vector_routing::{route, NotRouted, SimilarityQuery};
    let query = SimilarityQuery {
        show_deleted: true,
        ..Default::default()
    };
    let error = route(&query, &[]).unwrap_err();
    let query::error::QueryError::VectorRouting(reason) = error else {
        panic!("expected a typed routing refusal");
    };
    assert_eq!(reason, NotRouted::ShowDeleted);
    assert_eq!(reason.reason(), "showDeleted");
}

#[test]
fn a_mutation_name_failure_keeps_its_original_message() {
    let error = query::mapper::parse_mutation_name("create_").unwrap_err();
    assert!(matches!(error, query::error::QueryError::MutationName(_)));
    assert!(error.is_invalid_request());
    assert_eq!(
        error.to_string(),
        "Invalid mutation name 'create_': collection name cannot be empty"
    );
}
