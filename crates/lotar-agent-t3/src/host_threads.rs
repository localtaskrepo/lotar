//! The threads of host jobs (DEV-901, DEV-990), with feature `machine`:
//! they run on the hosts' T3 Code, in a project at the same path, and lotar
//! lists them there without keeping an idle host awake.

use super::kept::HostThread;
use crate::config::AgentConfigExt;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// Add the project's threads on the configured agent hosts lotar asks now
/// ([`hosts_to_ask`]) to `listed`, routing each to its host; the job threads
/// on hosts that weren't listed and no list showed settled.
pub(super) fn list(tasks_dir: &Path, project: &Path, listed: &mut Vec<serde_json::Value>) -> HashSet<String> {
    let hosts = crate::config::resolution::config_for_project(tasks_dir, None).map(|config| config.agent().agent_hosts.clone()).unwrap_or_default();
    let lists = lists_dir(tasks_dir);
    let hosted = with_pending(&lists, &hosts, super::kept::hosted_threads(tasks_dir));
    let mut unlisted: HashSet<String> = hosts.keys().cloned().collect();
    for (name, ssh) in hosts_to_ask(tasks_dir, &lists, &hosts, &hosted) {
        let script = format!("t3 thread list --project {} --json", crate::services::agent_hosts::quote(&project.to_string_lossy()));
        match ssh.run(&script).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(text.trim()).ok()) {
            Some(serde_json::Value::Array(there)) => {
                note_listed(&lists, &name, &hosted, &there);
                route_listed(&ssh, &there);
                unlisted.remove(&name);
                listed.extend(there);
            }
            _ => note_failed(&lists, &name, &hosted),
        }
    }
    note_pending(&lists, &hosts, &hosted);
    unknown_threads(&unlisted, &hosted)
}

/// How long a host whose thread list failed isn't asked again unless a job
/// runs or waits there, or a job thread is new there: longer than an idle
/// host waits before it powers off (DEV-990).
const RETRY_FAILED_LIST: Duration = Duration::from_secs(30 * 60);

/// The host threads of lotar's jobs, by [`HostThread::key`], a list of their
/// host showed settled, or left out as settled or archived (DEV-990).
static KNOWN_SETTLED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Where the processes of the tasks directory note, one file of each kind
/// per host (DEV-990), a failed thread list (`.failed`: its time is the
/// failure's, its lines the host's job threads then), and the host's job
/// threads no list showed settled yet (`.pending`), so a thread whose job
/// logs are pruned keeps its host asked until a list shows it settled. A
/// worker and `lotar serve` share them, so neither asks a host again before
/// [`RETRY_FAILED_LIST`].
fn lists_dir(tasks_dir: &Path) -> PathBuf {
    use crate::services::agent_queue_service::{canonical_tasks_dir, queue_dir, queue_hash};
    queue_dir().join(format!("host-lists-{}", queue_hash(&canonical_tasks_dir(tasks_dir))))
}

fn host_file(dir: &Path, name: &str, kind: &str) -> PathBuf {
    dir.join(format!("{}.{kind}", crate::services::text::safe_name(name, "-_", '_')))
}

fn failure_file(dir: &Path, name: &str) -> PathBuf {
    host_file(dir, name, "failed")
}

/// `hosted`, the job threads the job logs name on hosts, and those the
/// pending notes of the configured `hosts` keep that the logs no longer name.
fn with_pending(dir: &Path, hosts: &BTreeMap<String, crate::config::types::AgentHostConfig>, mut hosted: Vec<HostThread>) -> Vec<HostThread> {
    for name in hosts.keys() {
        let text = std::fs::read_to_string(host_file(dir, name, "pending")).unwrap_or_default();
        for (thread, job) in text.lines().filter_map(|line| line.split_once(' ')) {
            let noted = HostThread { host: name.clone(), thread: thread.to_string(), job: job.to_string() };
            if !hosted.iter().any(|known| known.key() == noted.key()) {
                hosted.push(noted);
            }
        }
    }
    hosted
}

/// Note each host's job threads of `hosted` that no list showed settled, and
/// drop the note of a host with none. The worker and `lotar serve` both
/// write it, from what they saw before their lists: under a lock, each adds
/// its threads to the note and removes only those it knows settled, so
/// neither drops a thread the other noted meanwhile (DEV-990).
fn note_pending(dir: &Path, hosts: &BTreeMap<String, crate::config::types::AgentHostConfig>, hosted: &[HostThread]) {
    let settled = KNOWN_SETTLED.lock().map(|known| known.clone()).unwrap_or_default();
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    for name in hosts.keys() {
        let file = host_file(dir, name, "pending");
        let Ok(lock) = crate::services::locked_file::lock_file(&host_file(dir, name, "pending.lock"), Some(crate::services::locked_file::STATE_LOCK_WAIT))
        else {
            continue;
        };
        let noted = std::fs::read_to_string(&file).unwrap_or_default();
        let mut pending: Vec<String> = noted.lines().map(str::to_string).collect();
        for key in hosted.iter().filter(|known| &known.host == name).map(HostThread::key) {
            if !pending.contains(&key) {
                pending.push(key);
            }
        }
        pending.retain(|key| !settled.contains(key));
        if pending.is_empty() {
            let _ = std::fs::remove_file(&file);
        } else if noted != pending.join("\n") {
            let partial = host_file(dir, name, "pending.new");
            if std::fs::write(&partial, pending.join("\n")).is_ok() {
                let _ = std::fs::rename(&partial, &file);
            }
        }
        drop(lock);
    }
}

/// The job threads of `hosted` on `unlisted` hosts that no list showed settled.
fn unknown_threads(unlisted: &HashSet<String>, hosted: &[HostThread]) -> HashSet<String> {
    let settled = KNOWN_SETTLED.lock().map(|known| known.clone()).unwrap_or_default();
    hosted.iter().filter(|known| unlisted.contains(&known.host) && !settled.contains(&known.key())).map(|known| known.thread.clone()).collect()
}

/// The configured hosts lotar asks for threads now, by name, of `hosted`, the
/// job threads on hosts (DEV-990). Each ssh call
/// keeps the host from idling and powering off, so lotar asks only a host
/// within its `hours`, and there one where a job of the tasks directory runs
/// or waits for an answer, or one with a job thread no list of it showed
/// settled yet (a new one, one a new job continued, or still unsettled),
/// unless its list failed in the last [`RETRY_FAILED_LIST`] and no job
/// thread is new there since.
fn hosts_to_ask(
    tasks_dir: &Path,
    failures: &Path,
    hosts: &BTreeMap<String, crate::config::types::AgentHostConfig>,
    hosted: &[HostThread],
) -> Vec<(String, crate::services::agent_hosts::Ssh)> {
    if hosts.is_empty() {
        return Vec::new();
    }
    let mut busy: HashSet<String> = crate::services::agent_hosts::running_per_host(&crate::services::agent_active_jobs::list(tasks_dir))
        .into_iter()
        .filter(|(_, jobs)| *jobs > 0)
        .map(|(name, _)| name)
        .collect();
    busy.extend(super::hosts_waited_on());
    pick_hosts(failures, hosts, jiff::Timestamp::now(), &busy, hosted)
}

fn pick_hosts(
    failures: &Path,
    hosts: &BTreeMap<String, crate::config::types::AgentHostConfig>,
    now: jiff::Timestamp,
    busy: &HashSet<String>,
    hosted: &[HostThread],
) -> Vec<(String, crate::services::agent_hosts::Ssh)> {
    let settled = KNOWN_SETTLED.lock().map(|known| known.clone()).unwrap_or_default();
    hosts
        .iter()
        .filter(|(name, host)| {
            if !crate::services::agent_hosts::within_hours(host, now) {
                return false;
            }
            if busy.contains(*name) {
                return true;
            }
            hosted.iter().any(|known| &known.host == *name && !settled.contains(&known.key())) && !failed_lately(failures, name, hosted)
        })
        .map(|(name, host)| (name.clone(), crate::services::agent_hosts::Ssh::new(&host.ssh)))
        .collect()
}

/// Whether a process of the tasks directory noted a failed list of the host
/// `name` in the last [`RETRY_FAILED_LIST`], and every job thread of
/// `hosted` there was known then.
fn failed_lately(failures: &Path, name: &str, hosted: &[HostThread]) -> bool {
    let file = failure_file(failures, name);
    let Some(age) = std::fs::metadata(&file).and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok()) else {
        return false;
    };
    if age >= RETRY_FAILED_LIST {
        return false;
    }
    let known = std::fs::read_to_string(&file).unwrap_or_default();
    let known: HashSet<&str> = known.lines().collect();
    hosted.iter().filter(|known| known.host == name).all(|thread| known.contains(thread.key().as_str()))
}

/// Note what `there`, the thread list of the host `name`, shows of its job threads in `hosted`.
fn note_listed(failures: &Path, name: &str, hosted: &[HostThread], there: &[serde_json::Value]) {
    let _ = std::fs::remove_file(failure_file(failures, name));
    let unsettled: HashSet<&str> = there
        .iter()
        .filter(|thread| !thread.get("settled").and_then(serde_json::Value::as_bool).unwrap_or(false))
        .filter_map(|thread| thread.get("threadId").and_then(serde_json::Value::as_str))
        .collect();
    if let Ok(mut known) = KNOWN_SETTLED.lock() {
        for thread in hosted.iter().filter(|thread| thread.host == name) {
            if unsettled.contains(thread.thread.as_str()) {
                known.remove(&thread.key());
            } else {
                known.insert(thread.key());
            }
        }
    }
}

/// Route each thread `there`, a host's thread list, shows to that host, so
/// settling one goes there, also one whose job log was pruned before this
/// process started and so taught it no route (DEV-990).
fn route_listed(ssh: &crate::services::agent_hosts::Ssh, there: &[serde_json::Value]) {
    for thread in there.iter().filter_map(|thread| thread.get("threadId").and_then(serde_json::Value::as_str)) {
        super::host::route_thread(thread, ssh);
    }
}

/// Note for every process of the tasks directory that the host `name`'s list failed, with its job threads now.
fn note_failed(failures: &Path, name: &str, hosted: &[HostThread]) {
    let threads: Vec<String> = hosted.iter().filter(|thread| thread.host == name).map(HostThread::key).collect();
    if std::fs::create_dir_all(failures).is_ok() {
        let _ = std::fs::write(failure_file(failures, name), threads.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::{HostThread, failure_file, note_failed, note_listed, note_pending, pick_hosts, route_listed, unknown_threads, with_pending};
    use crate::config::AgentConfigExt;
    use std::collections::HashSet;
    use std::path::Path;

    fn asked(
        failures: &Path,
        hosts: &std::collections::BTreeMap<String, crate::config::types::AgentHostConfig>,
        busy: &[&str],
        hosted: &[HostThread],
    ) -> Vec<String> {
        let busy: HashSet<String> = busy.iter().map(|name| (*name).to_string()).collect();
        pick_hosts(failures, hosts, jiff::Timestamp::now(), &busy, hosted).into_iter().map(|(name, _)| name).collect()
    }

    fn thread(host: &str, id: &str) -> HostThread {
        job(host, id, &format!("job-{id}"))
    }

    fn job(host: &str, id: &str, job: &str) -> HostThread {
        HostThread { host: host.to_string(), thread: id.to_string(), job: job.to_string() }
    }

    fn hosts() -> std::collections::BTreeMap<String, crate::config::types::AgentHostConfig> {
        // The night host's hours start two hours from now: closed.
        let hour = (jiff::tz::TimeZone::UTC.to_datetime(jiff::Timestamp::now()).hour() + 2) % 24;
        let closed = format!("{hour:02}:00-{:02}:00", (hour + 1) % 24);
        let config = format!(
            "default:\n  project: DEV\nagent:\n  hosts:\n    day990:\n      ssh: day990\n      t3_environment: day990\n    night990:\n      ssh: night990\n      t3_environment: night990\n      hours: \"{closed}\"\n      timezone: UTC\n    idle990:\n      ssh: idle990\n      t3_environment: idle990\n"
        );
        crate::config::normalization::parse_global_from_yaml_str(&config).expect("hosts").agent().agent_hosts.clone()
    }

    /// DEV-990: a host is asked for threads within its hours only, while a
    /// job lotar sent there runs or waits for an answer, or while it holds a
    /// job thread no list of it showed settled; else not, so it can idle and power off.
    #[test]
    fn a_host_is_asked_for_threads_only_while_a_job_or_kept_thread_lives_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        let failures = dir.path();
        let hosts = hosts();

        assert!(asked(failures, &hosts, &[], &[]).is_empty(), "no job thread on any host, none busy");
        assert!(
            asked(failures, &hosts, &["night990"], &[thread("night990", "t-night")]).is_empty(),
            "a running or waiting job, a kept thread: outside its hours"
        );
        assert_eq!(asked(failures, &hosts, &["day990"], &[]), ["day990"], "a job runs or waits there");

        let mut hosted = vec![thread("day990", "t-day-1")];
        assert_eq!(asked(failures, &hosts, &[], &hosted), ["day990"], "a job thread no list showed yet");
        note_listed(
            failures,
            "day990",
            &hosted,
            &[serde_json::json!({"threadId": "t-day-1", "settled": true}), serde_json::json!({"threadId": "owners-own", "settled": false})],
        );
        assert!(asked(failures, &hosts, &[], &hosted).is_empty(), "its job thread settled; the owner's own doesn't count");

        hosted.push(thread("day990", "t-day-2"));
        assert_eq!(asked(failures, &hosts, &[], &hosted), ["day990"], "a new job ended there since: its thread isn't known settled");
        note_listed(failures, "day990", &hosted, &[serde_json::json!({"threadId": "t-day-2", "status": "completed", "settled": false})]);
        assert_eq!(asked(failures, &hosts, &[], &hosted), ["day990"], "a kept thread lives there");
        note_listed(failures, "day990", &hosted, &[]);
        assert!(asked(failures, &hosts, &[], &hosted).is_empty(), "left out of the list: settled or archived");
    }

    /// DEV-990: a failed list holds every process of the tasks directory off
    /// the host (the note is a shared file), until a job runs or waits there
    /// or a new job thread ends there.
    #[test]
    fn a_failed_list_holds_every_process_off_until_new_work() {
        let dir = tempfile::tempdir().expect("tempdir");
        let failures = dir.path();
        let hosts = hosts();
        let mut idle = vec![thread("idle990", "t-idle-1")];
        note_failed(failures, "idle990", &idle);
        assert!(failure_file(failures, "idle990").is_file(), "noted where the worker and `lotar serve` both read it");
        assert!(asked(failures, &hosts, &[], &idle).is_empty(), "its list just failed: not asked every look");
        assert_eq!(asked(failures, &hosts, &["idle990"], &idle), ["idle990"], "a job runs there all the same");

        idle.push(thread("idle990", "t-idle-2"));
        assert_eq!(asked(failures, &hosts, &[], &idle), ["idle990"], "a job started and ended there since the failure");
        note_listed(failures, "idle990", &idle, &[]);
        assert!(!failure_file(failures, "idle990").exists(), "a list that works clears the note");
    }

    /// DEV-990: a host thread a list showed settled stays settled when a
    /// later look skips its host; one no list showed is unknown.
    #[test]
    fn a_skipped_host_keeps_the_settled_threads_it_showed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hosted = vec![thread("dyson990", "t-dyson-settled"), thread("dyson990", "t-dyson-new")];
        note_listed(dir.path(), "dyson990", &hosted[..1], &[serde_json::json!({"threadId": "t-dyson-settled", "settled": true})]);
        let skipped = HashSet::from(["dyson990".to_string()]);
        assert_eq!(unknown_threads(&skipped, &hosted), HashSet::from(["t-dyson-new".to_string()]));
        assert!(unknown_threads(&HashSet::new(), &hosted).is_empty(), "a host listed this look: nothing unknown");
    }

    /// DEV-990: a job that continues a thread lotar knows on a host is new
    /// work there, also when it ends between two looks: the host is asked
    /// despite a recent failed list, and the thread's earlier settlement
    /// no longer counts.
    #[test]
    fn a_job_that_continues_a_host_thread_is_new_work_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        let failures = dir.path();
        let hosts = hosts();
        let first = vec![job("idle990", "t-cont", "job-1")];
        note_listed(failures, "idle990", &first, &[serde_json::json!({"threadId": "t-cont", "settled": true})]);
        assert!(asked(failures, &hosts, &[], &first).is_empty(), "the first job's thread settled");
        note_failed(failures, "idle990", &first);

        let continued = vec![job("idle990", "t-cont", "job-2")];
        assert_eq!(asked(failures, &hosts, &[], &continued), ["idle990"], "a second job ran the same thread since");
        let skipped = HashSet::from(["idle990".to_string()]);
        assert_eq!(unknown_threads(&skipped, &continued), HashSet::from(["t-cont".to_string()]), "its settlement was the first job's");
    }

    /// DEV-990: a host job thread no list showed settled keeps its host
    /// asked after its job logs are pruned (outside the host's hours, say),
    /// until a list shows it settled; then the host is left to idle.
    #[test]
    fn a_pending_host_thread_outlives_its_pruned_log() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lists = dir.path();
        let hosts = hosts();
        let logged = with_pending(lists, &hosts, vec![thread("idle990", "t-pruned")]);
        note_pending(lists, &hosts, &logged);

        let pruned = with_pending(lists, &hosts, Vec::new());
        assert_eq!(pruned, logged, "the pending note keeps the thread its pruned log named");
        assert_eq!(asked(lists, &hosts, &[], &pruned), ["idle990"], "so its host is still asked");

        note_listed(lists, "idle990", &pruned, &[]);
        note_pending(lists, &hosts, &pruned);
        assert!(with_pending(lists, &hosts, Vec::new()).is_empty(), "shown settled: the note goes");
        assert!(asked(lists, &hosts, &[], &[]).is_empty(), "and the idle host isn't asked");
    }

    /// DEV-990: the worker and `lotar serve` note pending host threads from
    /// what each saw before its list. One whose snapshot is older doesn't
    /// drop a thread the other noted since, nor a newer job of a thread it
    /// knows settled; it removes only the exact job it saw settled.
    #[test]
    fn overlapping_looks_keep_each_others_pending_threads() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lists = dir.path();
        let hosts = hosts();
        let first = job("idle990", "t-overlap", "job-1");
        let stale = with_pending(lists, &hosts, vec![first.clone()]);
        note_listed(lists, "idle990", &stale, &[serde_json::json!({"threadId": "t-overlap", "settled": true})]);

        let continued = job("idle990", "t-overlap", "job-2");
        let other = thread("idle990", "t-other");
        note_pending(lists, &hosts, &[continued.clone(), other.clone()]);
        note_pending(lists, &hosts, &stale);

        let pending = with_pending(lists, &hosts, Vec::new());
        assert_eq!(pending, [continued, other], "both kept; the settled job-1 isn't noted");
    }

    /// DEV-990: a thread a host's list shows is routed to that host, so a
    /// process that started after its job log was pruned settles it there,
    /// not on this machine's T3 Code.
    #[test]
    fn a_listed_host_thread_is_routed_to_its_host() {
        let ssh = crate::services::agent_hosts::Ssh::new("dyson990");
        assert!(super::super::host::thread_route("t-pruned-route").is_none(), "no job log taught the route");
        route_listed(&ssh, &[serde_json::json!({"threadId": "t-pruned-route", "status": "failed", "settled": false})]);
        assert_eq!(super::super::host::thread_route("t-pruned-route"), Some(ssh));
    }
}
