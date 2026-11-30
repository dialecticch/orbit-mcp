//! Deep async paths keep their futures on the heap.
//!
//! A poll function's frame holds every future it awaits while it is built, so
//! nested awaits stack up and can overflow a tokio worker stack in debug builds.
//! [`on_heap`] builds the future in its own short call and returns it boxed, so
//! the awaiting frame holds one pointer; `Box::pin(f(..))` at the call site
//! would still build `f(..)` in the caller's frame first.

use std::future::Future;
use std::pin::Pin;

/// A boxed future, as [`on_heap`] returns it.
pub type HeapFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Build `make`'s future here and box it: await the result instead of the
/// future itself on a deep path.
#[inline(never)]
pub fn on_heap<'a, Fut>(make: impl FnOnce() -> Fut) -> HeapFuture<'a, Fut::Output>
where
    Fut: Future + Send + 'a,
{
    Box::pin(make())
}
