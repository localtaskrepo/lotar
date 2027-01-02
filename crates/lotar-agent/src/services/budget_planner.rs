//! The budget planner (DEV-1457): starts tickets so a provider's usage window
//! is spent by its reset, not before. `agent.planner.<provider>` names the
//! tickets it may start and how; a job's end and a changed usage reading
//! re-plan, never a timer. `lotar agent plan` shows the plan.
//!
//! The model: the budget ends at `100 - reserve` percent (100 within a day of
//! the reset), so the rate it may spend is what is left over the hours left.
//! Work lotar didn't start (background) takes its share first. A started
//! ticket is in flight for `flight` hours (the mean of the last week's fix
//! tickets), so the plan keeps `spare × flight` percent in flight (Little's
//! law); a ticket's cost is its effort times the cost factor ($ per effort
//! unit), over the provider's dollars per 1%.

use crate::api_types::{TaskDTO, TaskUpdate};
use crate::config::AgentConfigExt;
use crate::config::types::{AgentPlannerConfig, AgentPlannerStart, ResolvedConfig};
use crate::errors::AgentResult;
use crate::services::agent_usage_history::UsageRecord;
use crate::services::provider_usage::UsageReading;
use crate::services::task_edit::TaskEdit;
use crate::services::task_service::{TaskService, TaskUpdateContext};
use crate::storage::manager::Storage;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const HOUR: f64 = 3600.0;
/// Readings with use a dollars-per-percent fit needs; the history keeps
/// whole-percent changes, so about 5 points used.
const MIN_POINTS: usize = 5;
/// Closed planner tickets from which a window's own cost factor counts alone:
/// the first ones cost more than the window's mean (DEV-1844).
const FULL_CLOSED: usize = 100;
/// How far below the budget's end the forecast may land before it drifts behind.
const BAND: f64 = 10.0;
/// The readings the pace is measured over, and the span they must cover.
const PACE_HOURS: f64 = 6.0;
const PACE_MIN_SPAN: f64 = 2.0;
/// The fix tickets the flight time is the mean of.
const FLIGHT_DAYS: i64 = 7;
const DEFAULT_FLIGHT: f64 = 1.0;
/// Tickets the forecast lists.
const SHOWN: usize = 10;
/// Started tickets the state keeps.
const KEEP_STARTED_DAYS: i64 = 14;
/// Resets this close are the same window (Codex's reset drifts).
const SAME_WINDOW_SECS: i64 = 600;
/// A reading older than this is no longer current once a job of its
/// provider ended after it (DEV-1524): the jobs used the window since. A
/// quiet provider's older reading still counts, so a plan starts work again.
const MAX_READING_HOURS: f64 = 3.0;
/// How long a plan waits for another process's plan to finish.
const LOCK_WAIT: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------- the model

/// Where the budget ends: `100 - reserve`, all of it within a day of the reset.
pub fn budget_end(reserve: f64, hours_left: f64) -> f64 {
    if hours_left <= 24.0 { 100.0 } else { 100.0 - reserve }
}

/// Percent per hour that spends what is left to `end` by the reset.
pub fn spend_rate(used: f64, end: f64, hours_left: f64) -> f64 {
    (end - used).max(0.0) / hours_left.max(1.0 / 60.0)
}

/// Dollars per 1% through the origin over `(dollars, used percent)` points;
/// none below [`MIN_POINTS`].
pub fn fit_per_percent(points: &[(f64, f64)]) -> Option<f64> {
    let points: Vec<_> = points.iter().filter(|(_, used)| *used > 0.0).collect();
    if points.len() < MIN_POINTS {
        return None;
    }
    let (dot, square) = points.iter().fold((0.0, 0.0), |(dot, square), (dollars, used)| (dot + dollars * used, square + used * used));
    Some(dot / square).filter(|fit| fit.is_finite() && *fit > 0.0)
}

/// Dollars per effort unit, and where from: the last window's factor (1
/// without one) moves to the ratio of sums over this window's closed tickets'
/// `(dollars, effort)` in step with their number, all the way at
/// [`FULL_CLOSED`].
pub fn fit_cost_factor(closed: &[(f64, f64)], last: Option<f64>) -> (f64, &'static str) {
    let closed: Vec<_> = closed.iter().filter(|(_, effort)| *effort > 0.0).collect();
    let dollars: f64 = closed.iter().map(|(dollars, _)| dollars).sum();
    let effort: f64 = closed.iter().map(|(_, effort)| effort).sum();
    let measured = dollars / effort;
    if !(measured.is_finite() && measured > 0.0) {
        return last.map_or((1.0, "default"), |last| (last, "previous window"));
    }
    if closed.len() >= FULL_CLOSED {
        return (measured, "fit");
    }
    let weight = closed.len() as f64 / FULL_CLOSED as f64;
    (last.unwrap_or(1.0) * (1.0 - weight) + measured * weight, "blend")
}

/// Mean hours a ticket is in flight, from each ticket's queued and running
/// seconds; [`DEFAULT_FLIGHT`] without any.
pub fn flight_hours(per_ticket_secs: &[f64]) -> f64 {
    if per_ticket_secs.is_empty() {
        return DEFAULT_FLIGHT;
    }
    let mean = per_ticket_secs.iter().sum::<f64>() / per_ticket_secs.len() as f64 / HOUR;
    if mean > 0.0 { mean } else { DEFAULT_FLIGHT }
}

/// Percent per hour over `(hours ago, used percent)` readings of the last
/// [`PACE_HOURS`]; none when they span less than [`PACE_MIN_SPAN`].
pub fn pace(readings: &[(f64, f64)]) -> Option<f64> {
    let recent: Vec<_> = readings.iter().filter(|(ago, _)| *ago <= PACE_HOURS && *ago >= 0.0).collect();
    let oldest = recent.iter().max_by(|a, b| a.0.total_cmp(&b.0))?;
    let newest = recent.iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
    let span = oldest.0 - newest.0;
    (span >= PACE_MIN_SPAN).then(|| ((newest.1 - oldest.1) / span).max(0.0))
}

/// What the plan may start now.
#[derive(Debug, Clone, PartialEq)]
pub struct Admission {
    /// Positions in the waiting list, in order.
    pub start: Vec<usize>,
    /// Why nothing (more) starts.
    pub why: Option<String>,
    /// Percent per hour the planner's tickets may spend.
    pub spare: f64,
    /// Percent the plan may still put in flight.
    pub room: f64,
}

/// The inputs [`admit`] decides on.
pub struct AdmitInputs<'a> {
    /// The waiting tickets' costs in percent, in start order; infinite when unknown.
    pub costs: &'a [f64],
    pub holds: &'a [String],
    pub pace: Option<f64>,
    pub rate: f64,
    pub background: f64,
    pub flight: f64,
    pub in_flight: usize,
    pub in_flight_cost: f64,
}

/// Start the waiting tickets in order while their costs fit the room;
/// the first start always goes when nothing is in flight.
pub fn admit(inputs: &AdmitInputs) -> Admission {
    let spare = inputs.rate - inputs.background;
    let room = spare * inputs.flight - inputs.in_flight_cost;
    let stop = |why: String| Admission { start: Vec::new(), why: Some(why), spare, room };
    if inputs.costs.is_empty() {
        return stop("no eligible ticket waits".to_string());
    }
    if !inputs.holds.is_empty() {
        return stop(format!("held: {}", inputs.holds.join("; ")));
    }
    if let Some(pace) = inputs.pace.filter(|pace| *pace > inputs.rate) {
        return stop(format!("ahead: the pace of {pace:.2}%/h is over the rate of {:.2}%/h", inputs.rate));
    }
    if spare <= 0.0 {
        return stop(format!("no spare rate: other work uses {:.2}%/h of the {:.2}%/h", inputs.background, inputs.rate));
    }
    let mut left = room;
    let mut start = Vec::new();
    let mut why = None;
    for (index, cost) in inputs.costs.iter().enumerate() {
        if *cost <= left {
            left -= cost;
            start.push(index);
        } else if start.is_empty() && inputs.in_flight == 0 {
            // Nothing runs: the first ticket goes whatever its cost.
            left -= cost;
            start.push(index);
        } else {
            let cost = if cost.is_finite() { format!("{cost:.1}%") } else { "an unknown share".to_string() };
            why = Some(format!("the next ticket needs {cost}; {:.1}% of room is left", left.max(0.0)));
            break;
        }
    }
    Admission { start, why, spare, room }
}

/// When a waiting ticket starts and lands, in hours from now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Eta {
    pub start: f64,
    pub eta: f64,
    pub lands: bool,
}

/// Each waiting ticket's start and end in order, the in-flight work ahead of
/// them; `starting` ones start now. Unknown costs or no spare rate give
/// infinite hours.
pub fn forecast(costs: &[f64], starting: &[usize], spare: f64, flight: f64, in_flight_cost: f64, hours_left: f64) -> Vec<Eta> {
    let mut before = in_flight_cost;
    costs
        .iter()
        .enumerate()
        .map(|(index, cost)| {
            before += cost;
            let start = if starting.contains(&index) {
                0.0
            } else if spare > 0.0 && before.is_finite() {
                (before - spare * flight).max(0.0) / spare
            } else {
                f64::INFINITY
            };
            let eta = start + flight;
            Eta { start, eta, lands: eta <= hours_left }
        })
        .collect()
}

/// `ahead` when the pace uses the window up before the reset, `behind` when
/// it leaves more than [`BAND`] percent of the budget with tickets waiting;
/// with the projected percent at the reset.
pub fn drift(used: f64, pace: Option<f64>, hours_left: f64, end: f64, waiting: usize) -> (Option<&'static str>, Option<f64>) {
    let Some(pace) = pace else {
        return (None, None);
    };
    let projected = used + pace * hours_left.max(0.0);
    let kind = if projected > 100.0 {
        Some("ahead")
    } else if projected < end - BAND && waiting > 0 {
        Some("behind")
    } else {
        None
    };
    (kind, Some(projected))
}

// ---------------------------------------------------------------- the report

/// `lotar agent plan`: every configured provider's plan.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PlanOverview {
    /// No `agent.planner` setting: the planner starts nothing.
    pub configured: bool,
    pub providers: Vec<ProviderPlan>,
}

/// One provider's plan. Percentages are of the usage window; `null` where
/// the planner has no number yet.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProviderPlan {
    pub provider: String,
    pub window: String,
    pub used: Option<f64>,
    pub reset: Option<String>,
    pub hours_left: Option<f64>,
    /// Where the budget ends.
    pub end: Option<f64>,
    /// Percent per hour that ends the window at `end`.
    pub rate: Option<f64>,
    /// Percent per hour of work the planner didn't start.
    pub background: Option<f64>,
    /// Percent per hour over the last readings.
    pub pace: Option<f64>,
    pub dollars_per_percent: Option<f64>,
    /// `setting`, `fit`, `previous window` or `unknown`.
    pub dollars_per_percent_from: String,
    /// Dollars per effort unit.
    pub cost_factor: f64,
    /// `fit`, `blend` (of the last window's and this one's), `previous window` or `default`.
    pub cost_factor_from: String,
    pub flight_hours: f64,
    pub in_flight: Vec<PlannedTicket>,
    pub in_flight_cost: Option<f64>,
    /// Percent per hour left for the planner's tickets.
    pub spare: Option<f64>,
    /// Percent the plan may still put in flight.
    pub room: Option<f64>,
    pub holds: Vec<String>,
    /// The tickets the plan starts now.
    pub next: Vec<String>,
    /// Why nothing (more) starts.
    pub why: Option<String>,
    pub waiting: usize,
    /// Waiting tickets forecast to end before the reset.
    pub landing: usize,
    /// The first waiting tickets with their cost and forecast.
    pub tickets: Vec<PlannedTicket>,
    /// Waiting tickets forecast to end after their due date.
    pub due_at_risk: Vec<String>,
    /// Percent used at the reset at the current pace.
    pub projected: Option<f64>,
    /// `ahead` or `behind`.
    pub drift: Option<String>,
    /// Tickets this run started, and the start that failed.
    pub started: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PlannedTicket {
    pub id: String,
    pub title: String,
    /// Percent of the window; `null` when unknown.
    pub cost: Option<f64>,
    pub start: Option<String>,
    pub eta: Option<String>,
    pub lands: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    pub due_at_risk: bool,
}

// ---------------------------------------------------------------- the state

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PlannerState {
    #[serde(default)]
    providers: BTreeMap<String, ProviderState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ProviderState {
    /// Tickets the planner started, and when.
    #[serde(default)]
    started: Vec<Started>,
    /// This window's fits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calibration: Option<Calibration>,
    /// The newest fits from before this window, unchanged while it lasts: its
    /// cost factor blends from here, never from its own blended one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<Calibration>,
    /// Drift alarms sent: `<kind>:<reset>`.
    #[serde(default)]
    alarms: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Started {
    id: String,
    at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Calibration {
    reset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    per_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    factor: Option<f64>,
}

fn state_path() -> PathBuf {
    crate::services::state_dir::machine().join("planner.json")
}

fn load_state() -> PlannerState {
    std::fs::read_to_string(state_path()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn save_state(state: &PlannerState) -> AgentResult<()> {
    let path = state_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("Cannot create {}: {err}", dir.display()))?;
    }
    let json = serde_json::to_string_pretty(state).map_err(|err| err.to_string())?;
    crate::storage::safety::atomic_write_file(&path, &json).map_err(|err| format!("Cannot write {}: {err}", path.display()).into())
}

fn same_reset(a: &str, b: Timestamp) -> bool {
    a.parse::<Timestamp>().is_ok_and(|a| (a.as_second() - b.as_second()).abs() <= SAME_WINDOW_SECS)
}

/// Records a `kind` drift alarm for the window ending at `reset`; false when
/// one was sent for this window already (a reset within [`SAME_WINDOW_SECS`]).
fn note_alarm(alarms: &mut Vec<String>, kind: &str, reset: Timestamp) -> bool {
    let sent = alarms.iter().any(|alarm| alarm.split_once(':').is_some_and(|(sent_kind, sent_reset)| sent_kind == kind && same_reset(sent_reset, reset)));
    if sent {
        return false;
    }
    alarms.push(format!("{kind}:{reset}"));
    let keep = alarms.len().saturating_sub(20);
    alarms.drain(..keep);
    true
}

// ---------------------------------------------------------------- triggers

/// The folder the queue worker serves: the planner's home in that process.
static HOME: OnceLock<PathBuf> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);
static AGAIN: AtomicBool = AtomicBool::new(false);

/// The queue worker serves `tasks_dir`: readings its jobs report re-plan it.
pub fn serve(tasks_dir: &Path) {
    let _ = HOME.set(tasks_dir.to_path_buf());
}

/// A job ended (after its end rules): plan and start what fits, the ended
/// job no longer in flight.
pub fn on_job_end(tasks_dir: &Path, job_id: &str) {
    replan(tasks_dir, Some(job_id));
}

/// A usage reading changed: re-plan, in the background, the folder the queue
/// worker serves. Only the worker re-plans on a reading: another process (a
/// CLI command, `lotar serve`) may exit in the middle of a plan.
pub fn on_reading(provider: &str) {
    let Some(home) = HOME.get().cloned() else {
        return;
    };
    let provider = provider.to_string();
    let _ = std::thread::Builder::new().name("lotar-planner".to_string()).spawn(move || {
        let configured = crate::config::resolution::config_for_project(&home, None).is_ok_and(|config| config.agent().agent_planner.contains_key(&provider));
        if configured {
            replan(&home, None);
        }
    });
}

/// One plan at a time per process and machine; a trigger during a plan in
/// this process plans once more after it.
fn replan(tasks_dir: &Path, ended_job: Option<&str>) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        AGAIN.store(true, Ordering::SeqCst);
        return;
    }
    loop {
        AGAIN.store(false, Ordering::SeqCst);
        if let Err(err) = plan_locked(tasks_dir, ended_job) {
            eprintln!("[lotar][warn] The budget planner could not plan: {err}");
        }
        if !AGAIN.load(Ordering::SeqCst) {
            break;
        }
    }
    RUNNING.store(false, Ordering::SeqCst);
}

fn plan_locked(tasks_dir: &Path, ended_job: Option<&str>) -> AgentResult<()> {
    let dir = crate::services::state_dir::machine();
    std::fs::create_dir_all(&dir).map_err(|err| format!("Cannot create {}: {err}", dir.display()))?;
    let _lock = crate::storage::safety::acquire_storage_lock_within(&dir, "planner", LOCK_WAIT).map_err(|err| err.to_string())?;
    let overview = plan(tasks_dir, None, true, ended_job)?;
    for provider in overview.providers {
        if let Some(err) = provider.error {
            eprintln!("[lotar][warn] The budget planner ({}): {err}", provider.provider);
        }
    }
    Ok(())
}

/// Plan once and start what the plan admits, under the planner's lock
/// (`lotar agent plan --start`).
pub fn start_now(tasks_dir: &Path, provider: Option<&str>) -> AgentResult<PlanOverview> {
    let dir = crate::services::state_dir::machine();
    std::fs::create_dir_all(&dir).map_err(|err| format!("Cannot create {}: {err}", dir.display()))?;
    let _lock = crate::storage::safety::acquire_storage_lock_within(&dir, "planner", LOCK_WAIT).map_err(|err| err.to_string())?;
    plan(tasks_dir, provider, true, None)
}

// ---------------------------------------------------------------- the plan

/// A ticket the plan may start or has in flight.
struct Candidate {
    folder: PathBuf,
    task: TaskDTO,
    effort: Option<f64>,
}

/// What every provider's plan reads once.
struct Inputs {
    folders: Vec<PathBuf>,
    providers: crate::services::provider_registry::ProviderRegistry,
    readings: Vec<UsageReading>,
    history: Vec<UsageReading>,
    records: Vec<UsageRecord>,
    /// Tickets with a queued, running or parked job.
    busy: HashSet<String>,
    overviews: Vec<crate::api_types::AgentQueueOverview>,
    now: Timestamp,
}

/// The plan of `provider` (else every configured one) for the folders the
/// queue worker of `tasks_dir` serves. `apply` starts what it admits, sends
/// drift alarms and saves the planner's state; without it nothing changes.
pub fn plan(tasks_dir: &Path, provider: Option<&str>, apply: bool, ended_job: Option<&str>) -> AgentResult<PlanOverview> {
    let folders = crate::services::instance::worker_folders(tasks_dir);
    let home = folders.first().cloned().unwrap_or_else(|| tasks_dir.to_path_buf());
    let config = crate::config::resolution::config_for_project(&home, None)?;
    if config.agent().agent_planner.is_empty() {
        return Ok(PlanOverview::default());
    }
    let now = Timestamp::now();
    let since = now.checked_sub(jiff::SignedDuration::from_hours(24 * 8)).unwrap_or(now);
    let providers = crate::services::provider_registry::ProviderRegistry::of(&config);
    let mut inputs = Inputs {
        readings: crate::services::provider_usage::readings(&providers)?,
        history: crate::services::provider_usage::history(&providers, None, Some(since))?,
        records: folders.iter().flat_map(|folder| crate::services::agent_usage_history::records_in(folder)).collect(),
        busy: HashSet::new(),
        overviews: Vec::new(),
        folders,
        providers,
        now,
    };
    for folder in &inputs.folders {
        for job in crate::services::agent_job_service::AgentJobService::list_jobs_in(folder) {
            let ended = matches!(job.status.as_str(), "completed" | "failed" | "cancelled" | "paused");
            if !ended && ended_job != Some(job.id.as_str()) {
                inputs.busy.insert(job.ticket_id);
            }
        }
        if let Ok(overview) = crate::services::agent_queue_service::AgentQueueService::overview(folder) {
            let overview = overview.to_api();
            inputs.busy.extend(overview.pending.iter().map(|entry| entry.ticket_id.clone()));
            inputs.busy.extend(overview.waiting_for_prerequisites.iter().map(|entry| entry.ticket_id.clone()));
            inputs.overviews.push(overview);
        }
    }
    let mut state = load_state();
    let mut started_now = HashSet::new();
    let mut providers = Vec::new();
    for (name, planner) in &config.agent().agent_planner {
        if provider.is_some_and(|provider| !provider.eq_ignore_ascii_case(name)) {
            continue;
        }
        let entry = state.providers.entry(name.clone()).or_default();
        providers.push(plan_provider(name, planner, &inputs, entry, apply, &mut started_now));
    }
    if apply {
        save_state(&state)?;
    }
    Ok(PlanOverview { configured: true, providers })
}

/// Whether `reading` still says how much of the window is used: read
/// within [`MAX_READING_HOURS`], or no job of its provider ended after it.
fn is_current(reading: &UsageReading, records: &[&UsageRecord], now: Timestamp) -> bool {
    let Some(read) = at(&reading.read_at) else {
        return false;
    };
    hours_between(read, now) <= MAX_READING_HOURS || !records.iter().any(|record| at(&record.finished_at).is_some_and(|finished| finished > read))
}

/// The provider a usage record ran on, by the name `agent.providers` gives it.
fn provider_of(providers: &crate::services::provider_registry::ProviderRegistry, record: &UsageRecord) -> String {
    let name = record.provider.as_deref().unwrap_or(&record.runner);
    providers.find(name).map_or_else(|| name.to_ascii_lowercase(), |spec| spec.name.to_ascii_lowercase())
}

fn dollars(record: &UsageRecord) -> f64 {
    record.list_price_cost_usd.or(record.cost_usd).unwrap_or(0.0)
}

fn at(value: &str) -> Option<Timestamp> {
    value.parse().ok()
}

fn hours_between(from: Timestamp, to: Timestamp) -> f64 {
    (to.as_second() - from.as_second()) as f64 / HOUR
}

fn window_hours(window: &str) -> f64 {
    match window {
        "five_hour" => 5.0,
        _ => 24.0 * 7.0,
    }
}

fn effort_of(task: &TaskDTO) -> Option<f64> {
    let parsed = crate::utils::effort::parse_effort(task.effort.as_deref()?).ok()?;
    match parsed.kind {
        crate::utils::effort::EffortKind::Points(points) => Some(points),
        crate::utils::effort::EffortKind::TimeHours(hours) => Some(hours),
    }
}

fn project_of(id: &str) -> String {
    crate::storage::TaskId::parse(id).map(|parsed| parsed.project).unwrap_or_default()
}

/// Project configs and done statuses, read once per plan.
#[derive(Default)]
struct Projects(HashMap<(PathBuf, String), Option<ProjectRules>>);

/// A project's config and its done statuses.
type ProjectRules = (ResolvedConfig, HashSet<String>);

impl Projects {
    fn get(&mut self, folder: &Path, id: &str) -> Option<&ProjectRules> {
        let project = project_of(id);
        self.0
            .entry((folder.to_path_buf(), project.clone()))
            .or_insert_with(|| {
                let config = crate::config::resolution::config_for_project(folder, Some(&project)).ok()?;
                let done = crate::services::completion::effective_done_statuses(&config);
                Some((config, done))
            })
            .as_ref()
    }

    fn is_done(&mut self, folder: &Path, task: &TaskDTO) -> bool {
        self.get(folder, &task.id).is_some_and(|(_, done)| done.contains(&crate::types::status_key(task.status.as_str())))
    }

    /// Higher is more urgent: the position in the project's priorities.
    fn priority_rank(&mut self, folder: &Path, task: &TaskDTO) -> usize {
        self.get(folder, &task.id)
            .and_then(|(config, _)| {
                config.issue_priorities.values.iter().position(|priority| crate::types::eq_letters(priority.as_str(), task.priority.as_str()))
            })
            .unwrap_or(0)
    }
}

fn find_task(folders: &[PathBuf], id: &str) -> Option<(PathBuf, TaskDTO)> {
    folders.iter().find_map(|folder| TaskService::get(&Storage::new(folder), id, None).ok().map(|task| (folder.clone(), task)))
}

/// The eligible tickets in start order: `first` queries, then active sprint
/// members, then priority, then the oldest.
fn waiting_tickets(planner: &AgentPlannerConfig, inputs: &Inputs, projects: &mut Projects, skip: &HashSet<String>) -> AgentResult<Vec<Candidate>> {
    let mut ranked = Vec::new();
    for folder in &inputs.folders {
        let storage = Storage::new(folder);
        let base = crate::config::resolution::config_for_project(folder, None)?;
        let selected =
            crate::services::task_list::select(&storage, &base, folder, &planner.eligible).map_err(|err| format!("eligible `{}`: {err}", planner.eligible))?;
        let mut first = HashMap::new();
        for (rank, query) in planner.first.iter().enumerate() {
            let ids = crate::services::task_list::select_ids(&storage, &base, folder, query).map_err(|err| format!("first `{query}`: {err}"))?;
            for id in ids {
                first.entry(id).or_insert(rank);
            }
        }
        let sprints = crate::services::sprint_service::SprintService::list(&storage).unwrap_or_default();
        let active = crate::services::sprint_assignment::active_sprint_ids(&sprints);
        for (id, task) in selected {
            if inputs.busy.contains(&id) || skip.contains(&id) || projects.is_done(folder, &task) {
                continue;
            }
            if !task.relationships.depends_on.is_empty()
                && crate::services::relationships::blocked_dependencies(&storage, &id, &task.relationships.depends_on).is_ok_and(|open| !open.is_empty())
            {
                continue;
            }
            let rank = (
                first.get(&id).copied().unwrap_or(planner.first.len()),
                !task.sprints.iter().any(|sprint| active.contains(sprint)),
                std::cmp::Reverse(projects.priority_rank(folder, &task)),
                task.created.clone(),
                id,
            );
            ranked.push((rank, Candidate { folder: folder.clone(), effort: effort_of(&task), task }));
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(ranked.into_iter().map(|(_, candidate)| candidate).collect())
}

fn plan_provider(
    name: &str,
    planner: &AgentPlannerConfig,
    inputs: &Inputs,
    state: &mut ProviderState,
    apply: bool,
    started_now: &mut HashSet<String>,
) -> ProviderPlan {
    let now = inputs.now;
    let mut plan = ProviderPlan { provider: name.to_string(), window: planner.window.clone(), ..ProviderPlan::default() };
    state.started.retain(|started| at(&started.at).is_some_and(|when| hours_between(when, now) <= (KEEP_STARTED_DAYS * 24) as f64));
    let mut projects = Projects::default();

    let records: Vec<&UsageRecord> = inputs.records.iter().filter(|record| provider_of(&inputs.providers, record) == name.to_ascii_lowercase()).collect();

    // The window: the highest current reading across accounts.
    let in_window: Vec<&UsageReading> = inputs
        .readings
        .iter()
        .filter(|reading| reading.provider.eq_ignore_ascii_case(name) && reading.window.as_deref() == Some(planner.window.as_str()))
        .filter(|reading| reading.used_percent.is_some() && reading.resets_at.as_deref().and_then(at).is_some_and(|reset| reset > now))
        .collect();
    let reading = in_window
        .iter()
        .copied()
        .filter(|reading| is_current(reading, &records, now))
        .max_by(|a, b| a.used_percent.unwrap_or(0.0).total_cmp(&b.used_percent.unwrap_or(0.0)));
    let Some(reading) = reading else {
        let stale = in_window.iter().filter_map(|reading| at(&reading.read_at)).max();
        plan.why = Some(match stale {
            Some(read) => format!(
                "no current {} reading of {name}: the newest, from {read}, is over {MAX_READING_HOURS:.0} hours old and {name} jobs ended since",
                planner.window
            ),
            None => format!("no current {} reading of {name}", planner.window),
        });
        return plan;
    };
    let used = reading.used_percent.unwrap_or(0.0);
    let Some(reset) = reading.resets_at.as_deref().and_then(at) else {
        return plan;
    };
    let hours_left = hours_between(now, reset);
    let window_start = reset.checked_sub(jiff::SignedDuration::from_secs_f64(window_hours(&planner.window) * HOUR)).unwrap_or(now);
    let end = budget_end(planner.reserve, hours_left);
    let rate = spend_rate(used, end, hours_left);
    plan.used = Some(used);
    plan.reset = Some(reset.to_string());
    plan.hours_left = Some(hours_left);
    plan.end = Some(end);
    plan.rate = Some(rate);

    // Calibration: dollars per 1% and per effort unit.
    if state.calibration.as_ref().is_some_and(|calibration| !same_reset(&calibration.reset, reset)) {
        let (old, before) = (state.calibration.take().unwrap_or_default(), state.previous.take().unwrap_or_default());
        state.previous = Some(Calibration { reset: old.reset, per_percent: old.per_percent.or(before.per_percent), factor: old.factor.or(before.factor) });
    }
    let window_readings: Vec<&UsageReading> = inputs
        .history
        .iter()
        .chain(std::iter::once(reading))
        .filter(|item| item.provider.eq_ignore_ascii_case(name) && item.window.as_deref() == Some(planner.window.as_str()))
        .filter(|item| item.resets_at.as_deref().is_some_and(|item_reset| same_reset(item_reset, reset)))
        .collect();
    let points: Vec<(f64, f64)> = window_readings
        .iter()
        .filter_map(|item| {
            let read = at(&item.read_at)?;
            let spent: f64 = records
                .iter()
                .filter(|record| at(&record.finished_at).is_some_and(|finished| finished >= window_start && finished <= read))
                .map(|record| dollars(record))
                .sum();
            Some((spent, item.used_percent?))
        })
        .collect();
    let fit = fit_per_percent(&points);
    let previous = state.previous.clone().unwrap_or_default();
    let (per_percent, from) = match (planner.dollars_per_percent, fit, previous.per_percent) {
        (Some(setting), _, _) => (Some(setting), "setting"),
        (None, Some(fit), _) => (Some(fit), "fit"),
        (None, None, Some(last)) => (Some(last), "previous window"),
        _ => (None, "unknown"),
    };
    plan.dollars_per_percent = per_percent;
    plan.dollars_per_percent_from = from.to_string();

    let planner_ids: HashSet<String> = state.started.iter().map(|started| started.id.clone()).collect();
    let mut closed = Vec::new();
    let mut started_tickets = Vec::new();
    for id in &planner_ids {
        let Some((folder, task)) = find_task(&inputs.folders, id) else {
            continue;
        };
        if projects.is_done(&folder, &task) {
            let jobs: Vec<&&UsageRecord> = records.iter().filter(|record| record.ticket_id == *id).collect();
            let first = jobs.iter().filter(|record| record.round_kind != "triage").filter_map(|record| at(&record.started_at)).min();
            if first.is_some_and(|first| first >= window_start)
                && let Some(effort) = effort_of(&task)
            {
                closed.push((jobs.iter().map(|record| dollars(record)).sum(), effort));
            }
        } else {
            started_tickets.push(Candidate { folder, effort: effort_of(&task), task });
        }
    }
    let (factor, factor_from) = fit_cost_factor(&closed, previous.factor);
    plan.cost_factor = factor;
    plan.cost_factor_from = factor_from.to_string();
    state.calibration = Some(Calibration { reset: reset.to_string(), per_percent: fit, factor: (factor_from != "default").then_some(factor) });

    // Background: what the planner's tickets didn't use, per hour so far.
    let hours_elapsed = hours_between(window_start, now).max(1.0);
    let planner_dollars: f64 = records
        .iter()
        .filter(|record| planner_ids.contains(&record.ticket_id) && at(&record.started_at).is_some_and(|started| started >= window_start))
        .map(|record| dollars(record))
        .sum();
    let planner_percent = per_percent.map_or(0.0, |per_percent| planner_dollars / per_percent);
    let background = (used - planner_percent).max(0.0) / hours_elapsed;
    plan.background = Some(background);

    // Flight: the mean in-flight hours of last week's fix tickets.
    let week_ago = now.checked_sub(jiff::SignedDuration::from_hours(24 * FLIGHT_DAYS)).unwrap_or(now);
    let recent = |record: &&UsageRecord| at(&record.finished_at).is_some_and(|finished| finished >= week_ago);
    let fixed: HashSet<&str> =
        inputs.records.iter().filter(recent).filter(|record| record.round_kind == "fix").map(|record| record.ticket_id.as_str()).collect();
    let per_ticket: Vec<f64> = fixed
        .iter()
        .map(|id| {
            inputs
                .records
                .iter()
                .filter(recent)
                .filter(|record| record.ticket_id == *id)
                .map(|record| (record.queued_secs.unwrap_or(0) + record.running_secs.unwrap_or(0)) as f64)
                .sum()
        })
        .collect();
    let flight = flight_hours(&per_ticket);
    plan.flight_hours = flight;

    // Pace over the last readings of this window.
    let pace_points: Vec<(f64, f64)> = window_readings.iter().filter_map(|item| Some((hours_between(at(&item.read_at)?, now), item.used_percent?))).collect();
    let pace = pace(&pace_points);
    plan.pace = pace;

    // Waiting tickets and their costs.
    // A ticket the planner started belongs to its pipeline from then on: it is
    // not started again, even when its job has ended or never appeared.
    let skip: HashSet<String> = started_now.iter().chain(&planner_ids).cloned().collect();
    let waiting = match waiting_tickets(planner, inputs, &mut projects, &skip) {
        Ok(waiting) => waiting,
        Err(err) => {
            plan.error = Some(err.to_string());
            plan.why = Some(err.to_string());
            return plan;
        }
    };
    let efforts: Vec<f64> = waiting.iter().chain(&started_tickets).filter_map(|candidate| candidate.effort).collect();
    let median = median(&efforts).unwrap_or(1.0);
    let cost = |candidate: &Candidate| per_percent.map_or(f64::INFINITY, |per_percent| candidate.effort.unwrap_or(median) * factor / per_percent);
    let in_flight: Vec<&Candidate> = started_tickets.iter().filter(|candidate| inputs.busy.contains(&candidate.task.id)).collect();
    // An empty f64 sum is -0.0, which prints as `-0.0%`.
    let in_flight_cost = in_flight.iter().fold(0.0, |sum, candidate| sum + cost(candidate));
    plan.in_flight = in_flight.iter().map(|candidate| planned(candidate, cost(candidate), None, reset)).collect();
    plan.in_flight_cost = in_flight_cost.is_finite().then_some(in_flight_cost);

    let holds = holds(name, &inputs.overviews);
    let costs: Vec<f64> = waiting.iter().map(cost).collect();
    let admission = admit(&AdmitInputs { costs: &costs, holds: &holds, pace, rate, background, flight, in_flight: in_flight.len(), in_flight_cost });
    plan.holds = holds;
    plan.spare = Some(admission.spare);
    plan.room = admission.room.is_finite().then_some(admission.room);
    plan.next = admission.start.iter().map(|index| waiting[*index].task.id.clone()).collect();
    plan.why = admission.why.clone();
    plan.waiting = waiting.len();

    let etas = forecast(&costs, &admission.start, admission.spare, flight, in_flight_cost, hours_left);
    plan.landing = etas.iter().filter(|eta| eta.lands).count();
    let tickets: Vec<PlannedTicket> = waiting.iter().zip(&etas).map(|(candidate, eta)| planned(candidate, cost(candidate), Some((eta, now)), reset)).collect();
    plan.due_at_risk = tickets.iter().filter(|ticket| ticket.due_at_risk).map(|ticket| ticket.id.clone()).collect();
    plan.tickets = tickets.into_iter().take(SHOWN).collect();

    let still_waiting = waiting.len() - admission.start.len();
    let (kind, projected) = drift(used, pace, hours_left, end, still_waiting);
    plan.projected = projected;
    plan.drift = kind.map(str::to_string);

    if !apply {
        return plan;
    }
    for index in &admission.start {
        let candidate = &waiting[*index];
        match start(&candidate.folder, &candidate.task.id, &planner.start) {
            Ok(()) => {
                started_now.insert(candidate.task.id.clone());
                state.started.push(Started { id: candidate.task.id.clone(), at: now.to_string() });
                plan.started.push(candidate.task.id.clone());
            }
            Err(err) => {
                let message = format!("The budget planner could not start {}: {err}", candidate.task.id);
                crate::services::automation_service::report_automation_failure(&candidate.folder, &candidate.task.id, "budget planner", &message);
                plan.error = Some(message);
                break;
            }
        }
    }
    if let (Some(kind), Some(projected)) = (kind, projected)
        && note_alarm(&mut state.alarms, kind, reset)
    {
        let target = waiting
            .iter()
            .enumerate()
            .find(|(index, _)| !admission.start.contains(index))
            .map(|(_, candidate)| candidate)
            .or_else(|| in_flight.first().copied());
        if let Some(target) = target {
            let [plan_provider, plan_drift, plan_projected, plan_used, plan_end, plan_reset, plan_waiting] = crate::automation::template::PLAN_VARIABLES;
            let vars = [
                (plan_provider, name.to_string()),
                (plan_drift, kind.to_string()),
                (plan_projected, format!("{projected:.1}")),
                (plan_used, format!("{used:.1}")),
                (plan_end, format!("{end:.1}")),
                (plan_reset, reset.to_string()),
                (plan_waiting, still_waiting.to_string()),
            ];
            let mut storage = Storage::new(&target.folder);
            if let Err(err) = crate::services::automation_service::AutomationService::apply_task_event(
                &mut storage,
                crate::services::automation_service::AutomationEvent::PlanDrift,
                &target.task,
                None,
                &vars,
            ) {
                eprintln!("[lotar][warn] The budget planner's plan_drift rules on {} failed: {err}", target.task.id);
            }
        }
    }
    plan
}

fn median(values: &[f64]) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    match sorted.len() {
        0 => None,
        len if len % 2 == 0 => Some((sorted[middle - 1] + sorted[middle]) / 2.0),
        _ => Some(sorted[middle]),
    }
}

fn due_of(task: &TaskDTO) -> Option<Timestamp> {
    let due = task.due_date.as_deref()?;
    due.parse::<Timestamp>()
        .ok()
        .or_else(|| due.parse::<jiff::civil::Date>().ok().and_then(|date| jiff::tz::TimeZone::UTC.to_timestamp(date.at(23, 59, 59, 0)).ok()))
}

fn planned(candidate: &Candidate, cost: f64, eta: Option<(&Eta, Timestamp)>, reset: Timestamp) -> PlannedTicket {
    let after = |now: Timestamp, hours: f64| hours.is_finite().then(|| now.checked_add(jiff::SignedDuration::from_secs_f64(hours * HOUR)).ok()).flatten();
    let due = due_of(&candidate.task);
    let (start, end) = eta.map_or((None, None), |(eta, now)| (after(now, eta.start), after(now, eta.eta)));
    PlannedTicket {
        id: candidate.task.id.clone(),
        title: candidate.task.title.clone(),
        cost: cost.is_finite().then_some(cost),
        start: start.map(|at| at.to_string()),
        eta: end.map(|at| at.to_string()),
        lands: end.is_some_and(|end| end <= reset),
        due: candidate.task.due_date.clone(),
        due_at_risk: eta.is_some() && due.is_some_and(|due| end.is_none_or(|end| end > due)),
    }
}

/// What holds the provider's jobs: its holds and pauses, a pause of every
/// provider, the load, memory and disk gates.
fn holds(provider: &str, overviews: &[crate::api_types::AgentQueueOverview]) -> Vec<String> {
    let mut holds = Vec::new();
    for overview in overviews {
        for hold in overview.provider_holds.iter().filter(|hold| hold.provider.eq_ignore_ascii_case(provider)) {
            holds.push(format!("{} held until {}", hold.provider, hold.until));
        }
        for pause in overview.pauses.iter().filter(|pause| pause.provider.as_deref().is_none_or(|paused| paused.eq_ignore_ascii_case(provider))) {
            holds.push(format!("queue paused ({})", pause.reason));
        }
        if !overview.load_paused.is_empty() {
            holds.push("the machine's load".to_string());
        }
        if overview.memory_hold.is_some() {
            holds.push("memory".to_string());
        }
        if overview.disk_hold.is_some() {
            holds.push("disk space".to_string());
        }
    }
    holds.sort();
    holds.dedup();
    holds
}

/// Start a ticket as `agent.planner.<provider>.start` says, through a
/// normal update so its rules run: the tag removed first when it is there,
/// so it is added again.
fn start(folder: &Path, id: &str, how: &AgentPlannerStart) -> AgentResult<()> {
    let mut storage = Storage::new(folder);
    let task = TaskService::get(&storage, id, None)?;
    let context = |edit: TaskEdit| TaskUpdateContext { edit: Some(edit), emit_api_event: true, any_tag: true, no_actor: true, ..TaskUpdateContext::default() };
    let mut patch = TaskUpdate::default();
    let mut edit = TaskEdit::default();
    if let Some(tag) = &how.tag {
        if task.tags.iter().any(|existing| crate::types::eq_letters(existing, tag)) {
            let removal = TaskEdit { remove_tags: vec![tag.clone()], ..TaskEdit::default() };
            TaskService::update_with_context(&mut storage, id, TaskUpdate::default(), context(removal))?;
        }
        edit.add_tags.push(tag.clone());
    }
    if let Some(assign) = &how.assign {
        patch.assignee = Some(assign.clone());
    }
    TaskService::update_with_context(&mut storage, id, patch, context(edit))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A changed reading re-plans only in the queue worker (after `serve`):
    /// another process may exit in the middle of the plan's starts. The start
    /// tag needs no place in `issue.tags` (DEV-1713).
    #[test]
    fn a_reading_re_plans_only_in_the_queue_worker() {
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "default:\n  project: TEST\nissue:\n  tags: [ready]\nagent:\n  planner:\n    claude:\n      eligible: \"tag:ready\"\n      start:\n        tag: go\n",
        )
        .unwrap();
        // nextest runs each test in a process of its own.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
            std::env::set_var("LOTAR_INSTANCE_DIR", &tasks_dir);
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        let task = crate::api_types::TaskCreate { title: "Ready".to_string(), tags: vec!["ready".to_string()], ..Default::default() };
        let id = TaskService::create(&mut Storage::new(&tasks_dir), task).unwrap().id;
        let reset = Timestamp::now().checked_add(jiff::SignedDuration::from_hours(72)).unwrap().to_string();
        let reading = |used: f64| UsageReading {
            provider: "claude".to_string(),
            account: None,
            window: Some("seven_day".to_string()),
            status: "allowed".to_string(),
            used_percent: Some(used),
            resets_at: Some(reset.clone()),
            read_at: Timestamp::now().to_string(),
            job_id: None,
        };
        let started = || TaskService::get(&Storage::new(&tasks_dir), &id, None).unwrap().tags.iter().any(|tag| tag == "go");

        crate::services::provider_usage::record(reading(20.0));
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(!started(), "a reading outside the queue worker started {id}");

        serve(&tasks_dir);
        crate::services::provider_usage::record(reading(21.0));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !started() {
            assert!(std::time::Instant::now() < deadline, "the queue worker's reading didn't start {id}");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    #[test]
    fn the_budget_ends_below_the_reserve_until_the_last_day() {
        assert_eq!(budget_end(5.0, 48.0), 95.0);
        assert_eq!(budget_end(5.0, 12.0), 100.0);
        assert!((spend_rate(45.0, 95.0, 50.0) - 1.0).abs() < 1e-9);
        assert_eq!(spend_rate(97.0, 95.0, 50.0), 0.0);
    }

    #[test]
    fn a_drift_alarm_goes_once_per_window_and_kind() {
        let reset: Timestamp = "2026-12-20T10:00:00Z".parse().unwrap_or_default();
        let drifted = reset.checked_add(jiff::SignedDuration::from_secs(30)).unwrap_or_default();
        let next_week = reset.checked_add(jiff::SignedDuration::from_hours(168)).unwrap_or_default();
        let mut alarms = Vec::new();
        assert!(note_alarm(&mut alarms, "ahead", reset));
        assert!(!note_alarm(&mut alarms, "ahead", drifted), "a Codex reset 30 s later is the same window");
        assert!(note_alarm(&mut alarms, "behind", drifted));
        assert!(note_alarm(&mut alarms, "ahead", next_week));
        assert_eq!(alarms.len(), 3);
    }

    #[test]
    fn dollars_per_percent_needs_five_points() {
        let points = [(10.0, 1.0), (20.0, 2.0), (30.0, 3.0), (40.0, 4.0)];
        assert_eq!(fit_per_percent(&points), None);
        let points = [(10.0, 1.0), (20.0, 2.0), (30.0, 3.0), (40.0, 4.0), (50.0, 5.0)];
        assert!((fit_per_percent(&points).unwrap_or_default() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn the_cost_factor_moves_from_the_last_windows_to_its_own_ratio() {
        let factor = |count: usize, last: Option<f64>| fit_cost_factor(&vec![(6.0, 3.0); count], last);
        assert_eq!(factor(0, None), (1.0, "default"));
        assert_eq!(factor(0, Some(1.2)), (1.2, "previous window"));
        let (few, from) = factor(5, Some(1.2));
        assert!((few - 1.24).abs() < 1e-9 && from == "blend", "{few} {from}");
        let (first, _) = factor(5, None);
        assert!((first - 1.05).abs() < 1e-9, "{first}");
        // A ratio of sums, not a mean of ratios: 60 * $2 + 60 * $9 over 60 + 180.
        let mixed: Vec<_> = [(2.0, 1.0), (9.0, 3.0)].repeat(60);
        assert_eq!(fit_cost_factor(&mixed, Some(9.0)), (2.75, "fit"));
        assert_eq!(factor(100, Some(9.0)), (2.0, "fit"));
    }

    #[test]
    fn flight_is_the_mean_or_an_hour() {
        assert_eq!(flight_hours(&[]), 1.0);
        assert_eq!(flight_hours(&[3600.0, 3.0 * 3600.0]), 2.0);
    }

    #[test]
    fn pace_needs_two_hours_of_readings() {
        assert_eq!(pace(&[(1.0, 10.0), (0.0, 11.0)]), None);
        assert_eq!(pace(&[(4.0, 10.0), (2.0, 12.0), (0.0, 14.0), (9.0, 1.0)]), Some(1.0));
    }

    fn inputs<'a>(costs: &'a [f64], holds: &'a [String]) -> AdmitInputs<'a> {
        AdmitInputs { costs, holds, pace: None, rate: 2.0, background: 0.5, flight: 2.0, in_flight: 0, in_flight_cost: 0.0 }
    }

    #[test]
    fn admission_starts_in_order_while_the_costs_fit() {
        // Spare 1.5%/h over 2 h of flight: 3% of room.
        let admission = admit(&inputs(&[1.0, 1.5, 1.0, 0.1], &[]));
        assert_eq!(admission.start, vec![0, 1]);
        assert!(admission.why.is_some_and(|why| why.contains("next ticket")), "strict order: the fourth waits behind the third");
    }

    #[test]
    fn the_first_start_goes_when_nothing_is_in_flight() {
        let admission = admit(&inputs(&[f64::INFINITY, 1.0], &[]));
        assert_eq!(admission.start, vec![0]);
        let admission = admit(&AdmitInputs { in_flight: 1, in_flight_cost: 0.5, ..inputs(&[f64::INFINITY], &[]) });
        assert!(admission.start.is_empty());
    }

    #[test]
    fn holds_an_ahead_pace_and_no_spare_rate_start_nothing() {
        let held = ["memory".to_string()];
        assert!(admit(&inputs(&[1.0], &held)).start.is_empty());
        assert!(admit(&AdmitInputs { pace: Some(3.0), ..inputs(&[1.0], &[]) }).start.is_empty());
        assert!(admit(&AdmitInputs { background: 2.5, ..inputs(&[1.0], &[]) }).start.is_empty());
    }

    #[test]
    fn the_forecast_queues_tickets_behind_the_room() {
        let etas = forecast(&[1.0, 2.0, 3.0], &[0], 1.0, 2.0, 0.0, 5.0);
        assert_eq!(etas[0], Eta { start: 0.0, eta: 2.0, lands: true });
        assert_eq!(etas[1], Eta { start: 1.0, eta: 3.0, lands: true });
        assert_eq!(etas[2], Eta { start: 4.0, eta: 6.0, lands: false });
        assert!(forecast(&[f64::INFINITY], &[], 1.0, 1.0, 0.0, 5.0)[0].start.is_infinite());
    }

    #[test]
    fn drift_is_ahead_over_100_and_behind_below_the_band_with_work_waiting() {
        assert_eq!(drift(50.0, Some(2.0), 30.0, 95.0, 1), (Some("ahead"), Some(110.0)));
        assert_eq!(drift(50.0, Some(0.5), 30.0, 95.0, 1), (Some("behind"), Some(65.0)));
        assert_eq!(drift(50.0, Some(0.5), 30.0, 95.0, 0), (None, Some(65.0)));
        assert_eq!(drift(50.0, None, 30.0, 95.0, 1), (None, None));
    }

    #[test]
    fn holds_name_the_provider_pauses_and_gates() {
        let overview: crate::api_types::AgentQueueOverview = serde_json::from_value(serde_json::json!({
            "worker_state": "running",
            "pending": [],
            "waiting_for_prerequisites": [],
            "provider_holds": [
                {"provider": "codex", "since": "2026-12-01T00:00:00Z", "until": "2026-12-02T00:00:00Z"},
                {"provider": "claude", "since": "2026-12-01T00:00:00Z", "until": "2026-12-02T00:00:00Z"}
            ],
            "pauses": [{"reason": "signing", "message": "", "since": "", "next_try_at": ""}],
            "load_paused": []
        }))
        .unwrap_or_else(|err| panic!("overview: {err}"));
        let found = holds("claude", &[overview]);
        assert_eq!(found, vec!["claude held until 2026-12-02T00:00:00Z".to_string(), "queue paused (signing)".to_string()]);
    }

    /// DEV-1524: a reading two days old, with Claude jobs ended since, says
    /// nothing about the window now; with none ended since it still holds.
    #[test]
    fn dev1524_an_old_reading_is_current_only_while_no_job_ended_since() {
        let now: Timestamp = "2026-12-21T09:00:00Z".parse().unwrap_or_else(|err| panic!("now: {err}"));
        let reading = |read_at: &str| UsageReading {
            provider: "claude".to_string(),
            account: None,
            window: Some("seven_day".to_string()),
            status: "allowed".to_string(),
            used_percent: Some(40.0),
            resets_at: Some("2026-12-25T00:00:00Z".to_string()),
            read_at: read_at.to_string(),
            job_id: None,
        };
        let ended = UsageRecord { finished_at: "2026-12-21T08:00:00Z".to_string(), ..UsageRecord::default() };
        assert!(!is_current(&reading("2026-12-19T20:46:00Z"), &[&ended], now), "jobs ended after it");
        assert!(is_current(&reading("2026-12-19T20:46:00Z"), &[], now), "nothing ran since");
        assert!(is_current(&reading("2026-12-21T07:30:00Z"), &[&ended], now), "within the age bound");
    }
}
