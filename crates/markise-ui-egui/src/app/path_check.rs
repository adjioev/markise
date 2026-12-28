//! Looking at user paths off the UI thread and off the recovery worker (issue #299, Codex review
//! of the beta.3 stack): resolving a path on an unavailable network mount can block for
//! minutes, so the last session's files and the recent files are checked on a thread of their
//! own, and given up after a deadline.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use markise_engine::Wake;
use markise_engine::jobs::Hooks;

/// How long a check may take before what needs it goes on without it.
pub(super) const PATH_CHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// A check running on its own thread.
pub(super) struct PathCheck<T> {
    rx: Receiver<T>,
    deadline: Instant,
}

/// Where a [`PathCheck`] is.
pub(super) enum Checked<T> {
    Done(T),
    /// Not answered yet; the deadline is this far away.
    Waiting(Duration),
    /// Not answered by the deadline (or the thread is gone).
    GaveUp,
}

impl<T: Send + 'static> PathCheck<T> {
    /// Runs `check` on a thread named `name`; `wake` is called when it answers. The test hooks
    /// may stall the thread ([`markise_engine::jobs::JobHooks::before_path_check`]) and set a
    /// shorter deadline.
    pub(super) fn start(
        name: &str,
        hooks: &Hooks,
        wake: Wake,
        check: impl FnOnce() -> T + Send + 'static,
    ) -> Option<Self> {
        let (tx, rx) = channel();
        let stall = hooks.clone();
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            if let Some(h) = &stall.before_path_check {
                h();
            }
            let _ = tx.send(check());
            wake();
        });
        let timeout = hooks.path_check_timeout.unwrap_or(PATH_CHECK_TIMEOUT);
        spawned.ok().map(|_| PathCheck {
            rx,
            deadline: Instant::now() + timeout,
        })
    }

    /// The answer, if it is there.
    pub(super) fn poll(&self) -> Checked<T> {
        match self.rx.try_recv() {
            Ok(t) => Checked::Done(t),
            Err(TryRecvError::Empty) if Instant::now() < self.deadline => {
                Checked::Waiting(self.deadline.saturating_duration_since(Instant::now()))
            }
            Err(_) => Checked::GaveUp,
        }
    }
}
