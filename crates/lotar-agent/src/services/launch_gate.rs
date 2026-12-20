//! Launch gates: what holds new jobs back on the local machine (DEV-1212).
//!
//! A job starts here only when no registered gate holds it. The gates that
//! read this machine (memory and CPU, disk space) come with the `machine`
//! feature, on by default; a build without it starts jobs on slots and
//! provider limits alone. Each gate turns itself on in its own config
//! (`agent.memory_gate`, `agent.disk_gate`).

use std::path::Path;

/// What a gate needs to know of the job it may hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobKind {
    /// The job's profile is `light` (DEV-1266).
    pub light: bool,
    /// A merge job, which frees its worktree when it ends.
    pub merge: bool,
}

/// Why a gate holds new jobs on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    /// What a job waits for: `waits for <this>: …`.
    pub waits_for: String,
    /// The reading and since when it holds.
    pub description: String,
    /// A `light` profile's job starts anyway.
    pub passes_light: bool,
    /// A merge job starts anyway.
    pub passes_merge: bool,
    /// A job it holds may go to its profile's agent host instead (DEV-978).
    pub host_takes: bool,
}

impl Hold {
    /// Whether it holds a job of this kind.
    pub fn holds(&self, job: JobKind) -> bool {
        !(job.light && self.passes_light) && !(job.merge && self.passes_merge)
    }

    /// `waits for <what>: <description>`.
    pub fn wait_text(&self) -> String {
        format!("waits for {}: {}", self.waits_for, self.description)
    }

    /// What a queue look compares: the kind of hold, not its changing reading.
    pub fn key(&self) -> String {
        format!("{} (light {}, merge {}, host {})", self.waits_for, self.passes_light, self.passes_merge, self.host_takes)
    }
}

/// A check that holds new jobs on this machine.
pub trait LaunchGate: Send + Sync {
    /// Reads the machine when its last reading is stale; `Some` while it holds.
    fn check(&self, tasks_dir: &Path) -> Option<Hold>;

    /// The last reading, without reading again, for status lines.
    fn status(&self, tasks_dir: &Path) -> Option<Hold> {
        self.check(tasks_dir)
    }

    /// Frees what it can before the queue looks (idle builds for the disk gate).
    fn relieve(&self, _tasks_dir: &Path) {}
}

/// The gates of this build, in the order a waiting job names them.
pub fn gates() -> &'static [&'static dyn LaunchGate] {
    #[cfg(feature = "machine")]
    {
        &[&machine::MemoryGate, &machine::DiskGate]
    }
    #[cfg(not(feature = "machine"))]
    {
        &[]
    }
}

/// The holds the gates read now (see [`LaunchGate::check`]).
pub fn holds(tasks_dir: &Path) -> Vec<Hold> {
    gates().iter().filter_map(|gate| gate.check(tasks_dir)).collect()
}

/// The first hold on a job of this kind, read now.
pub fn first_hold(tasks_dir: &Path, job: JobKind) -> Option<Hold> {
    gates().iter().filter_map(|gate| gate.check(tasks_dir)).find(|hold| hold.holds(job))
}

/// The holds of the gates' last readings, in gate order (see [`LaunchGate::status`]).
pub fn statuses(tasks_dir: &Path) -> Vec<Hold> {
    gates().iter().filter_map(|gate| gate.status(tasks_dir)).collect()
}

/// The first hold on a job of this kind, from the last readings.
pub fn first_status(tasks_dir: &Path, job: JobKind) -> Option<Hold> {
    gates().iter().filter_map(|gate| gate.status(tasks_dir)).find(|hold| hold.holds(job))
}

/// Frees what the gates can before the queue looks (see [`LaunchGate::relieve`]).
pub fn relieve(tasks_dir: &Path) {
    for gate in gates() {
        gate.relieve(tasks_dir);
    }
}

#[cfg(feature = "machine")]
mod machine {
    use super::{Hold, LaunchGate};
    use crate::services::{disk_gate, memory_gate};
    use std::path::Path;

    /// Memory and CPU (DEV-623); a CPU-only hold lets a `light` job start (DEV-1266).
    pub(super) struct MemoryGate;

    /// Free disk space (DEV-837); a merge job passes, as it frees its worktree.
    pub(super) struct DiskGate;

    impl LaunchGate for MemoryGate {
        fn check(&self, tasks_dir: &Path) -> Option<Hold> {
            memory_gate::check(tasks_dir).map(|hold| hold.launch_hold())
        }

        fn status(&self, tasks_dir: &Path) -> Option<Hold> {
            memory_gate::status(tasks_dir).hold.map(|hold| hold.launch_hold())
        }
    }

    impl LaunchGate for DiskGate {
        fn check(&self, tasks_dir: &Path) -> Option<Hold> {
            disk_gate::check(tasks_dir).map(|hold| hold.launch_hold())
        }

        fn status(&self, tasks_dir: &Path) -> Option<Hold> {
            disk_gate::status(tasks_dir).map(|hold| hold.launch_hold())
        }

        /// Idle builds go while memory doesn't hold the machine (DEV-837).
        fn relieve(&self, tasks_dir: &Path) {
            if memory_gate::check(tasks_dir).is_none() {
                disk_gate::clean(tasks_dir);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hold(passes_light: bool, passes_merge: bool) -> Hold {
        Hold { waits_for: "x".to_string(), description: "y".to_string(), passes_light, passes_merge, host_takes: false }
    }

    #[test]
    fn a_hold_passes_the_jobs_it_names() {
        let plain = JobKind::default();
        let light = JobKind { light: true, merge: false };
        let merge = JobKind { light: false, merge: true };
        assert!(hold(false, false).holds(plain) && hold(false, false).holds(light) && hold(false, false).holds(merge));
        assert!(!hold(true, false).holds(light) && hold(true, false).holds(merge));
        assert!(!hold(false, true).holds(merge) && hold(false, true).holds(light));
        assert_eq!(hold(false, false).wait_text(), "waits for x: y");
    }

    #[cfg(not(feature = "machine"))]
    #[test]
    fn without_the_machine_feature_nothing_holds() {
        assert!(gates().is_empty());
    }
}
