//! The web server's open connections, so an exit finishes the requests it
//! accepted (DEV-2208). The process holds one server at most; the web server
//! reports here and the exits in [`crate::services::agent_job_service`] wait
//! here. A process without a web server has nothing to wait for.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long after the stop accepted requests may still run. Below the 20
/// seconds launchd gives a service before it kills it.
pub const FINISH_LIMIT: Duration = Duration::from_secs(15);

/// How long after the stop a connection may stay silent: long enough for a
/// request already on its way, short enough for a browser's spare sockets.
const SILENT_LIMIT: Duration = Duration::from_millis(500);

struct Open {
    listeners: usize,
    /// Accepted connections that sent nothing yet.
    silent: usize,
    /// Requests being read, handled or answered.
    requests: usize,
    stopped: Option<Instant>,
    /// [`finish`] returned: the process exits, so no request may start.
    finished: bool,
}

static OPEN: Mutex<Open> = Mutex::new(Open { listeners: 0, silent: 0, requests: 0, stopped: None, finished: false });
static CHANGED: Condvar = Condvar::new();

fn open() -> MutexGuard<'static, Open> {
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A listening socket's accept loop; dropped once its socket is closed.
pub struct Listening(());

impl Listening {
    pub fn start() -> Self {
        open().listeners += 1;
        Self(())
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        open().listeners -= 1;
        CHANGED.notify_all();
    }
}

/// An accepted connection; dropped once its request is answered.
pub struct Connection {
    requested: bool,
}

impl Connection {
    pub fn accepted() -> Self {
        open().silent += 1;
        Self { requested: false }
    }

    /// The first bytes of its request arrived. False when the process is
    /// about to exit: the request must not be handled.
    #[must_use]
    pub fn request(&mut self) -> bool {
        let mut open = open();
        if !self.requested && !open.finished {
            open.silent -= 1;
            open.requests += 1;
            self.requested = true;
        }
        self.requested
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut open = open();
        if self.requested {
            open.requests -= 1;
        } else {
            open.silent -= 1;
        }
        CHANGED.notify_all();
    }
}

/// Tell the accept loops to take what already connected and close their
/// sockets, so a later write is refused and its sender writes the files.
pub fn stop_accepting() {
    open().stopped.get_or_insert_with(Instant::now);
}

/// Whether [`stop_accepting`] was called: the process is about to exit.
pub fn stopping() -> bool {
    open().stopped.is_some()
}

/// Wait until every accepted request is answered, at most [`FINISH_LIMIT`]
/// after [`stop_accepting`]. Returns how many are still unanswered; no other
/// request starts afterwards.
pub fn finish() -> usize {
    let mut open = open();
    let stopped = *open.stopped.get_or_insert_with(Instant::now);
    loop {
        let passed = stopped.elapsed();
        let answered = open.listeners == 0 && open.requests == 0;
        if passed >= FINISH_LIMIT || (answered && (open.silent == 0 || passed >= SILENT_LIMIT)) {
            open.finished = true;
            return open.requests;
        }
        let limit = if answered { SILENT_LIMIT } else { FINISH_LIMIT };
        open = CHANGED.wait_timeout(open, limit - passed).unwrap_or_else(PoisonError::into_inner).0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_waits_for_requests_and_refuses_the_ones_after_it() {
        let listening = Listening::start();
        let (mut asked, mut silent) = (Connection::accepted(), Connection::accepted());
        assert!(asked.request());
        assert!(!stopping());
        stop_accepting();
        assert!(stopping());

        let finishing = std::thread::spawn(finish);
        drop(listening);
        std::thread::sleep(SILENT_LIMIT);
        assert!(!finishing.is_finished(), "a request is unanswered");
        drop(asked);
        assert_eq!(finishing.join().unwrap(), 0, "a silent connection doesn't hold the exit up");
        assert!(!silent.request(), "the process exits");
    }
}
