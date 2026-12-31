//! The user's process limit, for lotar's long-lived processes.

/// Raises this process's soft limit on the user's processes to the highest
/// one allowed; what it starts from then on inherits it. An agent's shell can
/// have a lower one, and a queue worker or server started from it would run
/// every later job and command under that (DEV-2492).
///
/// Best effort: a refusal leaves the limit as it is.
#[cfg(unix)]
pub fn raise() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: both calls only use the struct above, which outlives them.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NPROC, &raw mut limit) == 0 && limit.rlim_cur != limit.rlim_max {
            // macOS lowers what it gets to `kern.maxprocperuid` itself.
            limit.rlim_cur = limit.rlim_max;
            libc::setrlimit(libc::RLIMIT_NPROC, &raw const limit);
        }
    }
}

/// Windows has no such limit.
#[cfg(not(unix))]
pub fn raise() {}
