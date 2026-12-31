//! The user's process limit: raised for lotar's long-lived processes, and
//! what uses it up when a start is refused.

/// The soft and hard limit on the user's processes.
#[cfg(unix)]
fn limits() -> Option<libc::rlimit> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: the call only writes to the struct above, which outlives it.
    (unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &raw mut limit) } == 0).then_some(limit)
}

/// Raises this process's soft limit on the user's processes to the highest
/// one allowed; what it starts from then on inherits it. An agent's shell can
/// have a lower one, and a queue worker or server started from it would run
/// every later job and command under that (DEV-2492).
///
/// Best effort: a refusal leaves the limit as it is.
#[cfg(unix)]
pub fn raise() {
    let Some(mut limit) = limits().filter(|limit| limit.rlim_cur != limit.rlim_max) else { return };
    // macOS lowers what it gets to `kern.maxprocperuid` itself.
    limit.rlim_cur = limit.rlim_max;
    // SAFETY: the call only reads the struct above, which outlives it.
    unsafe {
        libc::setrlimit(libc::RLIMIT_NPROC, &raw const limit);
    }
}

/// Windows has no such limit.
#[cfg(not(unix))]
pub fn raise() {}

/// How many processes the user has and their most common programs, such as
/// `3988 of 4000 processes: 3307 bash, 210 node` (DEV-2491). Read without
/// starting a process; `None` when the process list can't be read. macOS
/// leaves out processes that ended but still wait for their parent, though
/// they count towards the limit: the number is then well below it.
#[cfg(unix)]
pub(super) fn in_use() -> Option<String> {
    let limit = limits().map(|limit| limit.rlim_cur).filter(|&limit| limit != libc::RLIM_INFINITY);
    most_common(own_programs()?, limit)
}

/// The program name of each of the user's processes.
#[cfg(unix)]
fn own_programs() -> Option<Vec<String>> {
    let mut system = sysinfo::System::new().ok()?;
    let refresh = sysinfo::ProcessRefreshKind::nothing().with_user(sysinfo::UpdateKind::Always).without_tasks();
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, false, refresh);
    // SAFETY: the call takes nothing and can't fail.
    let user = unsafe { libc::getuid() };
    let own = system.processes().values().filter(|process| process.user_id().is_some_and(|id| **id == user));
    Some(own.map(|process| process.name().to_string_lossy().into_owned()).collect())
}

/// Windows has no such limit.
#[cfg(not(unix))]
pub(super) fn in_use() -> Option<String> {
    None
}

/// The text of [`in_use`] for processes that run these programs.
#[cfg(unix)]
fn most_common(programs: Vec<String>, limit: Option<libc::rlim_t>) -> Option<String> {
    const SHOWN: usize = 5;
    let total = programs.len();
    if total == 0 {
        return None;
    }
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for program in programs {
        *counts.entry(program).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    // Stable, so equal counts stay in order of name.
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let shown: Vec<_> = counts.iter().take(SHOWN).map(|(program, count)| format!("{count} {program}")).collect();
    let limit = limit.map(|limit| format!(" of {limit}")).unwrap_or_default();
    Some(format!("{total}{limit} processes: {}", shown.join(", ")))
}

#[cfg(all(test, unix))]
mod tests {
    use super::{most_common, own_programs};

    #[test]
    fn the_most_common_programs_come_first() {
        let text = |programs: &[&str], limit| most_common(programs.iter().map(ToString::to_string).collect(), limit);
        let programs = ["zsh", "node", "bash", "e", "d", "bash", "node", "bash", "c"];
        assert_eq!(text(&programs, Some(4000)).as_deref(), Some("9 of 4000 processes: 3 bash, 2 node, 1 c, 1 d, 1 e"));
        assert_eq!(text(&["git", "git"], None).as_deref(), Some("2 processes: 2 git"));
        assert_eq!(text(&[], Some(4000)), None);
    }

    #[test]
    fn the_users_running_processes_are_read() {
        const CHILDREN: usize = 3;
        let mut children: Vec<_> = (0..CHILDREN).map(|_| crate::utils::spawn::spawn(std::process::Command::new("sleep").arg("60")).expect("sleep")).collect();
        let programs = own_programs();
        for child in &mut children {
            let _ = child.kill();
            let _ = child.wait();
        }
        let programs = programs.expect("the process list");
        assert!(programs.iter().filter(|program| *program == "sleep").count() >= CHILDREN, "{programs:?}");
    }
}
