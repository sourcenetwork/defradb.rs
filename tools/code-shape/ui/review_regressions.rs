// compile-flags: --crate-type=lib
#![allow(dead_code)]
#![deny(unfulfilled_lint_expectations)]

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

pub struct Growing<T>(T);

impl<T> Future for Growing<T> {
    type Output = (Growing<Option<T>>, Growing<Option<T>>);

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Pending
    }
}

#[expect(crate_result)]
pub fn growing() -> (Growing<()>, std::io::Result<()>) {
    (Growing(()), Ok(()))
}

type Two<T> = Option<Option<T>>;
type Four<T> = Two<Two<T>>;
type Eight<T> = Four<Four<T>>;
type Sixteen<T> = Eight<Eight<T>>;
type ThirtyTwo<T> = Sixteen<Sixteen<T>>;
type SixtyFour<T> = ThirtyTwo<ThirtyTwo<T>>;

#[expect(crate_result)]
pub fn nested_containers() -> SixtyFour<std::io::Result<()>> {
    None
}

pub mod unrelated {}
pub use unrelated as Result;

#[expect(crate_result)]
pub fn module_is_not_a_result_alias() -> std::io::Result<()> {
    Ok(())
}

#[expect(anonymous_callback)]
pub trait Named<Other>: Fn()
where
    Other: Fn(u8),
{
}

pub trait Factory {
    type Callback;
}

#[expect(anonymous_callback)]
pub trait NamedFactory
where
    Self: Factory<Callback: Fn(u8)>,
{
}

#[expect(callback_lifetime_name)]
pub trait NamedWhere<'a>
where
    Self: Fn(&'a u8),
{
}

#[expect(anonymous_callback, crate_result)]
pub fn consumes_error<Callback, Failure>(_: Callback) -> std::result::Result<(), Failure>
where
    Callback: FnOnce(Failure),
    Failure: From<std::io::Error>,
{
    Err(std::io::Error::other("created here").into())
}

#[expect(anonymous_callback, crate_result)]
pub fn async_consumes_error<Callback, Failure>(_: Callback) -> std::result::Result<(), Failure>
where
    Callback: std::ops::AsyncFnOnce(Failure),
    Failure: From<std::io::Error>,
{
    Err(std::io::Error::other("created here").into())
}

#[expect(anonymous_callback)]
pub fn supplies_error<Callback, Failure>(value: Callback) -> std::result::Result<(), Failure>
where
    Callback: FnOnce() -> std::result::Result<(), Failure>,
{
    value()
}

#[expect(crate_result)]
pub fn sender_is_not_an_error_source<Failure>(
    _: std::sync::mpsc::Sender<Failure>,
) -> std::result::Result<(), Failure>
where
    Failure: From<std::io::Error>,
{
    Err(std::io::Error::other("created here").into())
}

pub struct Endpoint<T>(T);

type NestedEndpoint<T> = Endpoint<Option<T>>;

#[expect(crate_result)]
pub fn nested_sync_sender_is_not_an_error_source<Failure>(
    _: &NestedEndpoint<std::sync::mpsc::SyncSender<Failure>>,
) -> std::result::Result<(), Failure>
where
    Failure: From<std::io::Error>,
{
    Err(std::io::Error::other("created here").into())
}

pub fn nested_receiver_supplies_error<Failure>(
    input: &NestedEndpoint<std::sync::mpsc::Receiver<Failure>>,
) -> std::result::Result<(), Failure> {
    match input.0.as_ref().and_then(|receiver| receiver.recv().ok()) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

pub struct SyncSender<T>(T);

pub fn same_named_wrapper_supplies_error<Failure>(
    input: SyncSender<(std::sync::mpsc::Sender<Failure>, Failure)>,
) -> std::result::Result<(), Failure> {
    let SyncSender((_, error)) = input;
    Err(error)
}

trait Choose {
    type Error;
}

struct Chosen;

impl Choose for Chosen {
    #[allow(erased_error_signature)]
    type Error = Box<dyn std::error::Error>;
}

#[expect(erased_error_signature)]
fn projected() -> <Chosen as Choose>::Error {
    Box::new(std::io::Error::other("error"))
}

macro_rules! paired_signatures {
    ($error:ty) => {
        #[allow(erased_error_signature)]
        fn allowed() -> $error {
            unimplemented!()
        }

        #[expect(erased_error_signature)]
        fn rejected() -> $error {
            unimplemented!()
        }
    };
}

paired_signatures!(Box<dyn std::error::Error>);
