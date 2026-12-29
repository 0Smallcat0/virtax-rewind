//! The session a guest's request is served in, known to the thread that
//! carries it out: a write that waits in the disk (for room in the pool, or
//! for its live layer to take writes) waits no more once its session has
//! ended, and is not written. It is never answered then, and stays in
//! flight for whatever serves the disk next.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

thread_local! {
    static ENDED: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// While held, what this thread asks of a disk is asked for a session that
/// has ended once `ended` is set.
pub struct Serving {
    before: Option<Arc<AtomicBool>>,
}

impl Serving {
    pub fn begin(ended: Arc<AtomicBool>) -> Self {
        let before = ENDED.with(|now| now.replace(Some(ended)));
        Self { before }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let before = self.before.take();
        ENDED.with(|now| *now.borrow_mut() = before);
    }
}

/// What tells whether what this thread asks of a disk is asked for a session
/// that has ended, if it is asked for a session.
pub(super) fn current() -> Option<Arc<AtomicBool>> {
    ENDED.with(|now| now.borrow().clone())
}

/// Carries out `asked`, whose writes wait in the disk for `most` at the
/// longest, as if their session ended then: one that still waits is not
/// written. With no time at all, only a write that waits for nothing is.
pub(super) fn within<T>(most: Duration, asked: impl FnOnce() -> T) -> T {
    let over = Arc::new(AtomicBool::new(most.is_zero()));
    if most.is_zero() {
        let _serving = Serving::begin(over);
        return asked();
    }
    std::thread::scope(|scope| {
        let (done, waits) = channel::<()>();
        let late = Arc::clone(&over);
        scope.spawn(move || {
            if waits.recv_timeout(most) == Err(RecvTimeoutError::Timeout) {
                late.store(true, Ordering::Release);
            }
        });
        let _serving = Serving::begin(over);
        let answer = asked();
        drop(done);
        answer
    })
}

/// Whether what this thread asks of a disk is asked for a session that has
/// ended.
pub fn ended() -> bool {
    ENDED.with(|now| {
        now.borrow()
            .as_ref()
            .is_some_and(|ended| ended.load(Ordering::Acquire))
    })
}
