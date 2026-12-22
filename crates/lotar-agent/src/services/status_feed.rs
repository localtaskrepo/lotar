//! The status feed for one LoTaR instance. Task events update the waiting
//! list and question dates by ticket. The feed reads the backlog at startup,
//! after a config change, and every [`FULL_READ_EVERY`] to catch missed events.

use crate::api_types::{
    StatusAgentHost, StatusFeed, StatusInstance, StatusMachine, StatusQueue, StatusQueueEntry, StatusRunningJob, StatusWaitingTicket, WaitingForYouEvent,
};
use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::services::agent_job_service::AgentJobService;
use crate::services::agent_queue_service::{AgentQueueService, QueuedEntry};
use crate::services::{agent_hosts, agent_job_service, disk_gate, load_supervisor, memory_gate, provider_gate};
use crate::storage::TaskFilter;
use crate::storage::layout::ArchiveFilter;
use crate::storage::locator::StorageLocator;
use crate::storage::manager::Storage;
use crate::storage::task::Task;
use crate::utils::fuzzy_match::member_key;
use jiff::{SignedDuration, Timestamp};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

/// The format's version: it grows when fields are added.
pub const VERSION: u32 = 5;

const FULL_READ_EVERY: Duration = Duration::from_secs(15 * 60);

/// The feed for the tasks directory. `request_base` is the address the
/// request came to (`http://<Host>`), the base of every link unless
/// `server.public_url` is set.
pub fn build(tasks_dir: &Path, request_base: &str) -> StatusFeed {
    let now = Timestamp::now();
    let config = crate::config::resolution::load_and_merge_configs(Some(tasks_dir)).ok();
    let base = config
        .as_ref()
        .and_then(|config| config.server_public_url.as_deref())
        .filter(|url| crate::config::types::public_url_problem(url).is_none())
        .unwrap_or(request_base)
        .trim_end_matches('/')
        .to_string();
    // The repository folder above the tasks folder names the instance.
    let root = tasks_dir.parent().unwrap_or(tasks_dir);
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let name = config
        .as_ref()
        .and_then(|config| config.ui.name.clone())
        .filter(|name| !name.trim().is_empty())
        .or_else(|| root.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "lotar".to_string());
    let ticket_url = |id: &str| format!("{base}/task/{id}");
    let storage = Storage::open_read_only(tasks_dir);

    let jobs = running_jobs(tasks_dir);
    let hosts = hosts(config.as_ref(), &jobs, now);
    let running = jobs
        .into_iter()
        .map(|(job, _)| StatusRunningJob {
            title: title_of(&storage, &job.ticket_id),
            job_url: format!("{base}/agents?job={}", job.job_id),
            ticket_url: ticket_url(&job.ticket_id),
            ..job
        })
        .collect();
    let Activity { waiting, questions: questions_24h, waiting_for, .. } = ticket_activity(tasks_dir, now);
    let mut waiting_count = BTreeMap::new();
    for assignee in waiting_for.into_values() {
        *waiting_count.entry(assignee).or_insert(0) += 1;
    }
    let waiting: Vec<StatusWaitingTicket> =
        waiting.into_iter().map(|ticket| StatusWaitingTicket { ticket_url: ticket_url(&ticket.ticket_id), ..ticket }).collect();

    let jobs_24h = agent_job_service::job_activity(tasks_dir, &base, now);
    let anomaly = config.as_ref().map(|config| config.agent().agent_anomaly.clone()).unwrap_or_default();
    let odd = crate::services::agent_anomaly::odd(&jobs_24h, &anomaly, &base);

    StatusFeed {
        version: VERSION,
        instance: StatusInstance { name, url: base.clone() },
        generated_at: now.to_string(),
        running,
        queue: queue(tasks_dir, &ticket_url),
        waiting,
        waiting_count,
        jobs_24h,
        hosts,
        machine: machine(tasks_dir),
        providers: provider_gate::providers(tasks_dir, &AgentJobService::active_job_providers()),
        questions_24h,
        stall: crate::services::queue_stall::current(tasks_dir),
        odd,
    }
}

fn hosts(config: Option<&ResolvedConfig>, running: &[(StatusRunningJob, Option<String>)], now: Timestamp) -> Vec<StatusAgentHost> {
    config
        .into_iter()
        .flat_map(|config| &config.agent().agent_hosts)
        .map(|(name, host)| StatusAgentHost {
            name: name.clone(),
            hours: host.hours.as_deref().map(str::trim).filter(|hours| !hours.is_empty()).map(str::to_string),
            timezone: host.time_zone().ok().and_then(|zone| zone.iana_name().map(str::to_string)),
            within_hours: agent_hosts::within_hours(host, now),
            reachable: agent_hosts::observed_reachability(name, host),
            last_seen_at: agent_hosts::last_seen(name, host).map(|at| at.to_string()),
            running_job_ids: running.iter().filter(|(_, placement)| placement.as_ref() == Some(name)).map(|(job, _)| job.job_id.clone()).collect(),
        })
        .collect()
}

/// This machine's gates and the load supervisor's allowance (DEV-1477).
fn machine(tasks_dir: &Path) -> StatusMachine {
    StatusMachine {
        disk: disk_gate::machine(tasks_dir),
        allowance: load_supervisor::current().map(|allowance| allowance.to_api()),
        ..memory_gate::machine(tasks_dir)
    }
}

/// The jobs of this process and those the other processes' records name,
/// oldest first. Links and titles are filled in by [`build`].
fn running_jobs(tasks_dir: &Path) -> Vec<(StatusRunningJob, Option<String>)> {
    let job = |job_id: String, ticket_id: String, profile: Option<String>, runner: String, started_at: String| StatusRunningJob {
        job_id,
        ticket_id,
        title: String::new(),
        profile: profile.unwrap_or_default(),
        runner,
        started_at,
        starting_since: None,
        job_url: String::new(),
        ticket_url: String::new(),
    };
    let mut jobs: Vec<_> = crate::services::agent_active_jobs::list(tasks_dir)
        .into_iter()
        .map(|record| {
            let running = StatusRunningJob {
                starting_since: record.starting_since,
                ..job(record.job_id, record.ticket_id, record.agent, record.runner, record.started_at)
            };
            (running, record.host)
        })
        .collect();
    let mut seen: HashSet<String> = jobs.iter().map(|(job, _)| job.job_id.clone()).collect();
    for own in agent_job_service::running_jobs_in_memory(tasks_dir) {
        if seen.insert(own.id.clone()) {
            let started_at = own.started_at.unwrap_or(own.created_at);
            jobs.push((job(own.id, own.ticket_id, own.agent, own.runner, started_at), own.host));
        }
    }
    jobs.sort_by(|(a, _), (b, _)| a.started_at.cmp(&b.started_at).then_with(|| a.job_id.cmp(&b.job_id)));
    jobs
}

fn queue(tasks_dir: &Path, ticket_url: &dyn Fn(&str) -> String) -> StatusQueue {
    let Ok(overview) = AgentQueueService::status_overview(tasks_dir) else {
        return StatusQueue { count: 0, held: false, held_reason: None, entries: Vec::new() };
    };
    let mut reasons: Vec<String> = Vec::new();
    // The last worker stopped on an error (DEV-1074).
    if let Some(err) = AgentQueueService::worker_error(tasks_dir).filter(|_| !overview.pending.is_empty()) {
        reasons.push(format!("the queue worker stopped: {err}"));
    }
    if let Some(hold) = &overview.memory.hold {
        reasons.push(format!("waiting for {}: {}", hold.gate.label(), hold.describe()));
    }
    if let Some(hold) = &overview.disk {
        reasons.push(format!("waiting for disk space: {}", hold.describe()));
    }
    reasons.extend(overview.pauses.iter().map(|pause| format!("the queue is {}", pause.summary())));
    let held_reason = (!reasons.is_empty()).then(|| reasons.join("; "));
    let entries: Vec<StatusQueueEntry> = overview
        .pending
        .into_iter()
        .map(|QueuedEntry { entry, waits_for, .. }| StatusQueueEntry {
            ticket_url: ticket_url(&entry.ticket_id),
            ticket_id: entry.ticket_id,
            profile: entry.agent,
            queued_at: entry.queued_at,
            waits_for,
        })
        .collect();
    StatusQueue { count: entries.len(), held: held_reason.is_some(), held_reason, entries }
}

fn title_of(storage: &Storage, id: &str) -> String {
    load(storage, id).map(|task| task.title).unwrap_or_default()
}

fn load(storage: &Storage, id: &str) -> Option<Task> {
    let project = crate::storage::TaskId::parse(id).ok()?.project;
    storage.get(id, &project).filter(|task| task.deleted_at.is_none())
}

/// A folder's waiting tickets and recent question dates, kept between calls.
struct TicketActivity {
    tasks_dir: PathBuf,
    read_at: Instant,
    /// Events since this folder's reading was last brought up to date.
    changes: Changes,
    waiting: BTreeMap<String, StatusWaitingTicket>,
    questions: BTreeMap<String, Vec<Timestamp>>,
    /// The tickets in a status their project's `issue.waiting_states` lists,
    /// with their assignee (`""` for none) (DEV-1480).
    waiting_for: BTreeMap<String, String>,
    /// Each project's effective `issue.waiting_states` and
    /// `issue.blocked_states`, the global lists under `""`; a config change
    /// reads everything again, which clears it.
    states: BTreeMap<String, ProjectStates>,
}

/// A project's configured waiting and blocked statuses (DEV-1480, DEV-1482).
#[derive(Default)]
struct ProjectStates {
    waiting: Vec<String>,
    blocked: Vec<String>,
}

impl TicketActivity {
    fn update(&mut self, id: String, task: &Task, since: Timestamp) {
        if !task.archived
            && let Some(status) = self.held_status(&id, task.status.as_str())
        {
            self.waiting.insert(id.clone(), waiting_ticket(&id, task, &status));
        }
        if !task.archived && self.is_waiting_state(&id, task.status.as_str()) {
            self.waiting_for.insert(id.clone(), task.assignee.clone().map(|assignee| assignee.trim().to_string()).unwrap_or_default());
        }
        let dates: Vec<_> = task
            .comments
            .iter()
            .filter(|comment| comment.question.is_some() && comment.deleted_at.is_none())
            .filter_map(|comment| comment.date.parse::<Timestamp>().ok())
            .filter(|date| *date > since)
            .collect();
        if !dates.is_empty() {
            self.questions.insert(id, dates);
        }
    }
}

impl TicketActivity {
    fn states_of(&mut self, project: &str) -> &ProjectStates {
        let tasks_dir = &self.tasks_dir;
        self.states.entry(project.to_string()).or_insert_with(|| {
            // A monorepo's sibling folder holds its project's configuration.
            let sibling = (!project.is_empty() && !tasks_dir.join(project).is_dir())
                .then(|| StorageLocator::candidate_task_roots(tasks_dir).into_iter().find(|root| root.join(project).is_dir()))
                .flatten();
            let root = sibling.as_deref().unwrap_or(tasks_dir);
            let Ok(config) = crate::config::resolution::config_for_project(root, Some(project).filter(|project| !project.is_empty())) else {
                return ProjectStates::default();
            };
            let names = |list: Option<crate::config::types::ConfigurableField<crate::types::TaskStatus>>| {
                list.map(|states| states.values.iter().map(|state| state.as_str().to_string()).collect()).unwrap_or_default()
            };
            ProjectStates { waiting: names(config.issue_waiting_states), blocked: names(config.issue_blocked_states) }
        })
    }

    fn states_of_ticket(&mut self, id: &str) -> &ProjectStates {
        let project = crate::storage::TaskId::parse(id).map(|parsed| parsed.project).unwrap_or_default();
        self.states_of(&project)
    }

    fn is_waiting_state(&mut self, id: &str, status: &str) -> bool {
        self.states_of_ticket(id).waiting.iter().any(|state| state.eq_ignore_ascii_case(status))
    }

    /// The configured status, waiting or blocked, that `status` is (DEV-1482).
    fn held_status(&mut self, id: &str, status: &str) -> Option<String> {
        let states = self.states_of_ticket(id);
        states.waiting.iter().chain(&states.blocked).find(|state| state.eq_ignore_ascii_case(status)).cloned()
    }

    /// Every project's waiting statuses, the global ones first, each once.
    fn all_waiting_states(&mut self) -> Vec<String> {
        self.states_of("");
        let mut all: Vec<String> = Vec::new();
        for state in self.states.values().flat_map(|states| &states.waiting) {
            if !all.iter().any(|seen| seen.eq_ignore_ascii_case(state)) {
                all.push(state.clone());
            }
        }
        all
    }
}

/// What the task events changed since the last call.
#[derive(Clone, Default)]
struct Changes {
    ids: HashSet<String>,
    read_all: bool,
}

/// Each folder's reading: a hub counts the folders it serves (DEV-1574).
static TICKETS: LazyLock<Mutex<BTreeMap<PathBuf, TicketActivity>>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));
static CHANGES: LazyLock<Mutex<Changes>> = LazyLock::new(|| Mutex::new(Changes::default()));
static LISTEN: Once = Once::new();

/// Note the tickets the server's events name: its own writes and the file
/// watcher's (other processes' writes).
fn listen_for_changes() {
    LISTEN.call_once(|| {
        let events = crate::api_events::subscribe();
        let spawned = std::thread::Builder::new().name("lotar-status-feed".into()).spawn(move || {
            for event in events {
                let Ok(mut changes) = CHANGES.lock() else { return };
                match event.kind.as_str() {
                    "task_created" | "task_updated" | "task_deleted" => {
                        for key in ["id", "moved_to"] {
                            if let Some(id) = event.data.get(key).and_then(|id| id.as_str()) {
                                changes.ids.insert(id.to_string());
                            }
                        }
                    }
                    // The file watcher emits task events with the changed IDs before project_changed.
                    "config_updated" => changes.read_all = true,
                    _ => {}
                }
            }
        });
        if spawned.is_err()
            && let Ok(mut changes) = CHANGES.lock()
        {
            changes.read_all = true;
        }
    });
}

/// What [`ticket_activity`] reads.
#[derive(Default)]
struct Activity {
    /// The waiting tickets, longest waiting first.
    waiting: Vec<StatusWaitingTicket>,
    /// Questions in the rolling window, by ticket.
    questions: BTreeMap<String, usize>,
    /// The tickets in a configured waiting status with their assignee, `""` for none.
    waiting_for: BTreeMap<String, String>,
    /// The configured waiting statuses of every project.
    waiting_states: Vec<String>,
}

fn ticket_activity(tasks_dir: &Path, now: Timestamp) -> Activity {
    listen_for_changes();
    let since = now - SignedDuration::from_hours(24);
    let Ok(mut folders) = TICKETS.lock() else {
        return Activity::default();
    };
    // The events are the whole server's: every kept folder gets them.
    let changes = CHANGES.lock().map(|mut changes| std::mem::take(&mut *changes)).unwrap_or_default();
    if changes.read_all || !changes.ids.is_empty() {
        for folder in folders.values_mut() {
            folder.changes.read_all |= changes.read_all;
            folder.changes.ids.extend(changes.ids.iter().cloned());
        }
    }
    let storage = Storage::open_read_only(tasks_dir);
    let list = folders.entry(tasks_dir.to_path_buf()).or_insert_with(|| read_all(tasks_dir, &storage, since));
    if list.changes.read_all || list.read_at.elapsed() >= FULL_READ_EVERY {
        *list = read_all(tasks_dir, &storage, since);
    }
    for id in std::mem::take(&mut list.changes.ids) {
        list.waiting.remove(&id);
        list.questions.remove(&id);
        list.waiting_for.remove(&id);
        if let Some(task) = load(&storage, &id) {
            list.update(id, &task, since);
        }
    }
    list.questions.retain(|_, dates| {
        dates.retain(|date| *date > since);
        !dates.is_empty()
    });
    let questions = list
        .questions
        .iter()
        .filter_map(|(id, dates)| {
            let count = dates.iter().filter(|date| **date <= now).count();
            (count > 0).then(|| (id.clone(), count))
        })
        .collect();
    let mut tickets: Vec<StatusWaitingTicket> = list.waiting.values().cloned().collect();
    tickets.sort_by(|a, b| a.since.cmp(&b.since).then_with(|| a.ticket_id.cmp(&b.ticket_id)));
    Activity { waiting: tickets, questions, waiting_for: list.waiting_for.clone(), waiting_states: list.all_waiting_states() }
}

fn read_all(tasks_dir: &Path, storage: &Storage, since: Timestamp) -> TicketActivity {
    let mut activity = TicketActivity {
        tasks_dir: tasks_dir.to_path_buf(),
        read_at: Instant::now(),
        changes: Changes::default(),
        waiting: BTreeMap::new(),
        questions: BTreeMap::new(),
        waiting_for: BTreeMap::new(),
        states: BTreeMap::new(),
    };
    let filter = TaskFilter { archived: ArchiveFilter::All, ..TaskFilter::default() };
    for (id, task) in storage.search(&filter) {
        activity.update(id, &task, since);
    }
    activity
}

/// The tickets in a configured waiting status assigned to the server's user,
/// from the feed's kept readings (DEV-1480): the `waiting_for_you` SSE event.
/// `folders` are the tasks folders the server serves, its own first, and
/// `owns` says whether a folder's reading counts a ticket. The tickets are
/// those `assignee=@me&has=waiting` lists: `@me` and the waiting statuses
/// are each folder's own (DEV-1574).
pub fn waiting_for_you<'a>(folders: impl IntoIterator<Item = &'a Path>, owns: impl Fn(&Path, &str) -> bool) -> WaitingForYouEvent {
    let mut event = WaitingForYouEvent { assignee: None, count: 0, statuses: Vec::new() };
    for (index, folder) in folders.into_iter().enumerate() {
        let me = crate::utils::identity::resolve_current_user(Some(folder));
        let activity = ticket_activity(folder, Timestamp::now());
        if let Some(key) = me.as_deref().map(member_key) {
            event.count += activity.waiting_for.iter().filter(|(id, assignee)| member_key(assignee) == key && owns(folder, id)).count();
        }
        for state in activity.waiting_states {
            if !event.statuses.iter().any(|seen| seen.eq_ignore_ascii_case(&state)) {
                event.statuses.push(state);
            }
        }
        if index == 0 {
            event.assignee = me;
        }
    }
    event
}

/// The ticket as the feed lists it, in `status`, a configured waiting or
/// blocked status.
fn waiting_ticket(id: &str, task: &Task, status: &str) -> StatusWaitingTicket {
    // The newest change into this status; a ticket created waiting has none.
    let since = task
        .history
        .iter()
        .rev()
        .find(|entry| entry.changes.iter().any(|change| change.field == "status" && change.new.as_deref().is_some_and(|new| new.eq_ignore_ascii_case(status))))
        .map_or_else(|| task.modified.clone(), |entry| entry.at.clone());
    StatusWaitingTicket {
        ticket_id: id.to_string(),
        title: task.title.clone(),
        status: status.to_string(),
        assignee: task.assignee.clone().filter(|assignee| !assignee.trim().is_empty()),
        since,
        ticket_url: String::new(),
    }
}
