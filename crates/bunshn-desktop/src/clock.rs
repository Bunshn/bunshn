//! The time that the guards against a press meant for something else go by. A test moves it
//! (`pass`), and need not wait.

use std::time::Instant;

pub(crate) fn now() -> Instant {
    #[cfg(test)]
    return Instant::now() + PASSED.get();
    #[cfg(not(test))]
    Instant::now()
}

#[cfg(test)]
thread_local! {
    /// A test has a thread of its own, on which its windows are too.
    static PASSED: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

#[cfg(test)]
pub(crate) fn pass(by: std::time::Duration) {
    PASSED.set(PASSED.get() + by);
}
