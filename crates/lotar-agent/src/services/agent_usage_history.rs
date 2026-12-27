//! Agent usage history (DEV-1293): one line per ended job in
//! `<logs dir>/usage-history.jsonl`, and reports summed from it.
//!
//! Job logs go after `agent.job_history.keep_days` or past `max_mb`; this file
//! keeps what each job used so Insights can chart it later. It sits next to
//! the job logs, per tasks folder like them, because ticket IDs and projects
//! only mean something within their folder; [`prune_job_logs`] leaves it alone
//! (it removes `job-*.jsonl` only). A folder without the file gets it filled
//! from the job logs still on disk the first time a job ends or a report
//! reads it ([`backfill`]).
//!
//! The file is append-only JSON Lines. A job that writes its end twice (a
//! paused job that ends again) has two lines: the last one counts.
//!
//! [`prune_job_logs`]: crate::services::agent_log_service::prune_job_logs

use crate::api_types::{AgentUsageReport, AgentUsageRow, AgentUsageTotals};
use crate::config::AgentConfigExt;
use crate::errors::AgentResult;
use crate::services::agent_log_service::{JobLogLine, is_job_log};
use crate::services::jsonl;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// The history's file name in the logs folder.
pub const HISTORY_FILE: &str = "usage-history.jsonl";

/// The statuses a job ends with; only these get a line.
const ENDED: [&str; 4] = ["completed", "failed", "cancelled", "paused"];

/// One ended job.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UsageRecord {
    pub job_id: String,
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// When the job ended (its status line).
    pub finished_at: String,
    /// When the job started.
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<String>,
    /// `fix`, `review`, `merge`, `triage` or `other`.
    pub round_kind: String,
    pub runner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// `completed`, `failed`, `cancelled` or `paused`.
    pub outcome: String,
    /// Paused on a provider's usage limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub usage_limit: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stalled: bool,
    /// Took over a T3 Code thread that ran again without a job.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takeover: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_price_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_secs: Option<u64>,
}

fn seconds_between(from: &str, to: &str) -> Option<u64> {
    let from: jiff::Timestamp = from.parse().ok()?;
    let to: jiff::Timestamp = to.parse().ok()?;
    u64::try_from(to.as_second() - from.as_second()).ok()
}

/// The record of the job a log holds, `None` while it has not ended or when
/// it has no header.
pub fn record_from_log(path: &Path) -> Option<UsageRecord> {
    let file = File::open(path).ok()?;
    let mut header = None;
    let mut status = None;
    let mut inputs = None;
    let mut stalled = false;
    let mut started_event = None;
    for line in jsonl::lines(BufReader::new(file)) {
        let Ok(line) = line else { break };
        // Cheap checks first: a log holds thousands of events.
        if line.starts_with(r#"{"type":"event""#) {
            if line.contains(r#""kind":"agent_job_stalled""#) {
                stalled = true;
            } else if started_event.is_none()
                && line.contains(r#""kind":"agent_job_started""#)
                && let Ok(JobLogLine::Event(entry)) = serde_json::from_str::<JobLogLine>(&line)
            {
                started_event = Some(entry.at);
            }
            continue;
        }
        match serde_json::from_str::<JobLogLine>(&line) {
            Ok(JobLogLine::Header(found)) if header.is_none() => header = Some(found),
            Ok(JobLogLine::Status(found)) => status = Some(found),
            Ok(JobLogLine::RunInputs(found)) if inputs.is_none() => inputs = Some(found),
            _ => {}
        }
    }
    let header = header?;
    let status = status.filter(|status| ENDED.contains(&status.status.as_str()))?;
    let usage = status.usage.clone().unwrap_or_default();
    let session = inputs.as_ref().and_then(|inputs| inputs.settings.session.as_ref());
    // Takeovers write `taken_over`; older ones `resumed` with the request as their only section.
    let takeover = session.is_some_and(|session| {
        session.mode == "taken_over"
            || (session.mode == "resumed" && inputs.as_ref().is_some_and(|inputs| inputs.sections.len() == 1 && inputs.sections[0].heading == "User request"))
    });
    let started_at = started_event.unwrap_or_else(|| header.created_at.clone());
    let round_kind = status.round_kind.clone().unwrap_or_else(|| crate::services::agent_job_service::round_kind(header.agent_profile.as_deref()).to_string());
    let metered = usage.input_tokens.is_some() || usage.output_tokens.is_some();
    Some(UsageRecord {
        job_id: header.job_id.clone(),
        project: crate::storage::TaskId::parse(&header.ticket_id).ok().map(|id| id.project),
        ticket_id: header.ticket_id.clone(),
        queued_secs: header.queued_at.as_deref().and_then(|queued| seconds_between(queued, &header.created_at)),
        running_secs: seconds_between(&started_at, &status.at),
        finished_at: status.at.clone(),
        started_at,
        queued_at: header.queued_at.clone(),
        agent_profile: header.agent_profile.clone(),
        round_kind,
        runner: header.runner.clone(),
        provider: usage.provider.clone().or_else(|| inputs.as_ref().and_then(|inputs| inputs.settings.provider.clone())),
        model: header.model.clone(),
        effort: header.effort.clone(),
        host: header.host.clone(),
        outcome: status.status.clone(),
        usage_limit: status.status == "paused" && status.resumes_at.is_some(),
        stalled,
        takeover,
        input_tokens: usage.input_tokens,
        cached_input_tokens: usage.cached_input_tokens.filter(|_| metered),
        cache_write_tokens: usage.cache_write_tokens.filter(|_| metered),
        output_tokens: usage.output_tokens,
        cost_usd: usage.cost_usd,
        list_price_cost_usd: usage.list_price_cost_usd,
        turns: usage.turns,
    })
}

fn history_path(dir: &Path) -> PathBuf {
    dir.join(HISTORY_FILE)
}

/// Whether `path` is a logs folder's usage history, which the folder's `*`
/// .gitignore may cover like its logs.
pub fn is_usage_history(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == HISTORY_FILE)
}

/// Add the line of the job whose log is `log` to its folder's history. A
/// folder without a history first gets one from all its logs, this job's
/// included.
pub fn record_job_end(log: &Path) -> std::io::Result<()> {
    let Some(dir) = log.parent() else { return Ok(()) };
    if !history_path(dir).exists() {
        return backfill(dir);
    }
    let Some(record) = record_from_log(log) else { return Ok(()) };
    append(dir, &record)
}

fn append(dir: &Path, record: &UsageRecord) -> std::io::Result<()> {
    let line = serde_json::to_string(record).map_err(std::io::Error::other)?;
    jsonl::append(&history_path(dir), true, &line)
}

/// Write the folder's history from the job logs on disk, oldest end first,
/// unless it has one already. Runs once per folder: afterwards each job adds
/// its own line as it ends.
pub fn backfill(dir: &Path) -> std::io::Result<()> {
    let target = history_path(dir);
    if target.exists() {
        return Ok(());
    }
    let mut records: Vec<UsageRecord> =
        fs::read_dir(dir)?.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| is_job_log(path)).filter_map(|path| record_from_log(&path)).collect();
    records.sort_by(|a, b| a.finished_at.cmp(&b.finished_at));
    let mut text = String::new();
    for record in &records {
        text.push_str(&serde_json::to_string(record).map_err(std::io::Error::other)?);
        text.push('\n');
    }
    let staged = dir.join(format!("{HISTORY_FILE}.{}.tmp", std::process::id()));
    fs::write(&staged, text)?;
    // Another process may have written it meanwhile: keep theirs and the lines added since.
    if target.exists() {
        return fs::remove_file(&staged);
    }
    fs::rename(&staged, &target)
}

/// The folder's records, one per job (its last line), filled from the logs
/// first when the folder has none yet. Unreadable lines are skipped.
pub fn load(dir: &Path) -> Vec<UsageRecord> {
    if dir.is_dir() {
        let _ = backfill(dir);
    }
    let Ok(file) = File::open(history_path(dir)) else {
        return Vec::new();
    };
    let mut by_job: HashMap<String, usize> = HashMap::new();
    let mut records: Vec<UsageRecord> = Vec::new();
    for line in jsonl::lines(BufReader::new(file)).map_while(Result::ok) {
        let Ok(record) = serde_json::from_str::<UsageRecord>(&line) else { continue };
        let record = corrected(record);
        match by_job.get(&record.job_id) {
            Some(&index) => records[index] = record,
            None => {
                by_job.insert(record.job_id.clone(), records.len());
                records.push(record);
            }
        }
    }
    records
}

/// A line from before DEV-1465 corrected: Antigravity reported uncached input apart from the cache buckets, and
/// lotar saved it as the whole prompt, so its cache reads exceeded its input. Lines where the input already holds
/// the cache buckets (written since) stay as they are.
fn corrected(mut record: UsageRecord) -> UsageRecord {
    let cached = record.cached_input_tokens.unwrap_or(0).saturating_add(record.cache_write_tokens.unwrap_or(0));
    if record.runner == "antigravity"
        && let Some(input) = record.input_tokens.filter(|input| *input < cached)
    {
        record.input_tokens = Some(input.saturating_add(cached));
    }
    record
}

/// The model prices per project: each record's project config, the home config included (DEV-1465).
pub type ModelPrices = BTreeMap<Option<String>, BTreeMap<String, crate::config::types::AgentModelPrice>>;

/// The prices that apply to the projects of `records`. A project whose config doesn't load has none.
pub fn model_prices(tasks_dir: &Path, records: &[UsageRecord]) -> ModelPrices {
    let mut prices = ModelPrices::new();
    for record in records {
        if !prices.contains_key(&record.project) {
            let config = crate::config::resolution::config_for_project(tasks_dir, record.project.as_deref());
            prices.insert(record.project.clone(), config.map(|config| config.agent().agent_model_prices.clone()).unwrap_or_default());
        }
    }
    prices
}

/// Price the record at today's prices from its tokens (DEV-1465), so jobs that ended before a price was set count
/// too: its model needs all four rates and the record its input and output (a missing cache bucket counts 0).
/// Otherwise the price saved when the job ended stays; neither: unpriced.
pub fn price(record: &mut UsageRecord, prices: &ModelPrices) {
    let today = (|| {
        let price = prices.get(&record.project)?.get(record.model.as_deref()?)?;
        let read = record.cached_input_tokens.unwrap_or(0);
        let written = record.cache_write_tokens.unwrap_or(0);
        let input = record.input_tokens?.checked_sub(read)?.checked_sub(written)?;
        price.cost(input, read, written, record.output_tokens?)
    })();
    if today.is_some() {
        record.list_price_cost_usd = today;
    }
}

/// What a report groups by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageDimension {
    /// The UTC day a job ended, `2026-12-09`.
    Day,
    /// The Monday (UTC) of the week a job ended.
    Week,
    Project,
    Ticket,
    Profile,
    /// The round: `fix`, `review`, `merge`, `triage` or `other`.
    Kind,
    Runner,
    Provider,
    Model,
    Outcome,
    /// The sprint of the job's ticket (DEV-1297): see [`Memberships`].
    Sprint,
    /// The release of the job's ticket (DEV-1297): see [`Memberships`].
    Release,
}

impl UsageDimension {
    pub const NAMES: [&'static str; 12] =
        ["day", "week", "project", "ticket", "profile", "kind", "runner", "provider", "model", "outcome", "sprint", "release"];

    pub fn parse(value: &str) -> AgentResult<Self> {
        Ok(match value.trim().to_ascii_lowercase().as_str() {
            "day" => Self::Day,
            "week" => Self::Week,
            "project" => Self::Project,
            "ticket" => Self::Ticket,
            "profile" | "agent" => Self::Profile,
            "kind" | "round" => Self::Kind,
            "runner" => Self::Runner,
            "provider" => Self::Provider,
            "model" => Self::Model,
            "outcome" | "status" => Self::Outcome,
            "sprint" => Self::Sprint,
            "release" => Self::Release,
            other => return Err(format!("Unknown grouping '{other}': use one of {}", Self::NAMES.join(", ")).into()),
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Project => "project",
            Self::Ticket => "ticket",
            Self::Profile => "profile",
            Self::Kind => "kind",
            Self::Runner => "runner",
            Self::Provider => "provider",
            Self::Model => "model",
            Self::Outcome => "outcome",
            Self::Sprint => "sprint",
            Self::Release => "release",
        }
    }

    /// Whether the keys are sprint or release IDs, which need [`Memberships`].
    fn is_membership(self) -> bool {
        matches!(self, Self::Sprint | Self::Release)
    }

    /// How rows sort: sprint and release IDs by number, `(none)` last; other keys as text.
    fn order(self, key: &str) -> (u64, String) {
        match self {
            Self::Sprint | Self::Release => (key.parse().unwrap_or(u64::MAX), key.to_string()),
            _ => (0, key.to_string()),
        }
    }

    /// `ticket` is the record's ticket under its current ID.
    fn key(self, record: &UsageRecord, ticket: &str, memberships: &Memberships) -> String {
        let or_none = |value: Option<&String>| value.cloned().unwrap_or_else(|| "(none)".to_string());
        match self {
            Self::Day | Self::Week => {
                let Ok(at) = record.finished_at.parse::<jiff::Timestamp>() else {
                    return "(none)".to_string();
                };
                let date = jiff::tz::Offset::UTC.to_datetime(at).date();
                let date = match self {
                    Self::Week => date.checked_sub(jiff::Span::new().days(i64::from(date.weekday().to_monday_zero_offset()))).unwrap_or(date),
                    _ => date,
                };
                date.to_string()
            }
            Self::Project => or_none(record.project.as_ref()),
            Self::Ticket => ticket.to_string(),
            Self::Profile => or_none(record.agent_profile.as_ref()),
            Self::Kind => record.round_kind.clone(),
            Self::Runner => record.runner.clone(),
            Self::Provider => or_none(record.provider.as_ref()),
            Self::Model => or_none(record.model.as_ref()),
            Self::Outcome => record.outcome.clone(),
            Self::Sprint => memberships.sprint_of(record).map_or_else(|| "(none)".to_string(), |id| id.to_string()),
            Self::Release => memberships.release_of(record).map_or_else(|| "(none)".to_string(), |id| id.to_string()),
        }
    }
}

/// The sprints and releases jobs count toward (DEV-1297), joined through their ticket. A job counts once, so
/// the rows add up to the total: of its ticket's sprints, the one that had started (actual start, else planned)
/// latest when the job ended, else the lowest ID; of its releases, the lowest ID. Jobs of a moved ticket count
/// toward the ticket it became.
#[derive(Debug, Default)]
pub struct Memberships {
    /// A job's ticket ID → the current ID of that ticket.
    current: HashMap<String, String>,
    /// Current ticket ID → its sprints and when each started.
    sprints: HashMap<String, Vec<(u32, Option<jiff::Timestamp>)>>,
    /// Current ticket ID → its releases.
    releases: HashMap<String, Vec<u32>>,
    sprint_names: HashMap<u32, String>,
    release_names: HashMap<u32, String>,
}

impl Memberships {
    /// The memberships of the tickets of `records` in the tasks folder.
    pub fn load(tasks_dir: &Path, records: &[UsageRecord]) -> Self {
        let storage = crate::Storage::new(tasks_dir);
        let moves = crate::storage::moves::MoveResolver::new(tasks_dir);
        let mut memberships = Memberships::default();
        for sprint in crate::services::sprint_service::SprintService::list(&storage).unwrap_or_default() {
            memberships.sprint_names.insert(sprint.id, crate::services::sprint_assignment::sprint_display_name(&sprint));
            let started = sprint
                .sprint
                .actual
                .as_ref()
                .and_then(|actual| actual.started_at.as_deref())
                .or_else(|| sprint.sprint.plan.as_ref().and_then(|plan| plan.starts_at.as_deref()))
                .and_then(|at| at.parse::<jiff::Timestamp>().ok());
            for entry in sprint.sprint.tasks.iter().filter(|entry| !entry.id.trim().is_empty()) {
                let list = memberships.sprints.entry(moves.current(&entry.id)).or_default();
                if !list.iter().any(|(id, _)| *id == sprint.id) {
                    list.push((sprint.id, started));
                }
            }
        }
        for release in crate::services::release_service::ReleaseService::list(tasks_dir).unwrap_or_default() {
            memberships.release_names.insert(release.id, release.release.display_name());
        }
        for record in records {
            if memberships.current.contains_key(&record.ticket_id) {
                continue;
            }
            let current = moves.current(&record.ticket_id);
            if !memberships.releases.contains_key(&current)
                && let Ok(id) = crate::storage::TaskId::parse(&current)
                && let Some(task) = storage.get(&current, &id.project)
                && !task.releases.is_empty()
            {
                memberships.releases.insert(current.clone(), task.releases);
            }
            memberships.current.insert(record.ticket_id.clone(), current);
        }
        memberships
    }

    fn ticket<'a>(&'a self, record: &'a UsageRecord) -> &'a str {
        self.current.get(&record.ticket_id).map_or(record.ticket_id.as_str(), String::as_str)
    }

    fn sprint_of(&self, record: &UsageRecord) -> Option<u32> {
        let sprints = self.sprints.get(self.ticket(record)).filter(|sprints| !sprints.is_empty())?;
        let ended = record.finished_at.parse::<jiff::Timestamp>().ok();
        let started =
            sprints.iter().filter_map(|(id, start)| Some((start.filter(|start| ended.is_some_and(|ended| *start <= ended))?, *id))).max().map(|(_, id)| id);
        started.or_else(|| sprints.iter().map(|(id, _)| *id).min())
    }

    fn release_of(&self, record: &UsageRecord) -> Option<u32> {
        self.releases.get(self.ticket(record))?.iter().copied().min()
    }

    /// The name of a sprint or release row's key.
    fn label(&self, dimension: UsageDimension, key: &str) -> Option<String> {
        let id: u32 = key.parse().ok()?;
        match dimension {
            UsageDimension::Sprint => Some(self.sprint_names.get(&id).cloned().unwrap_or_else(|| format!("Sprint {id}"))),
            UsageDimension::Release => self.release_names.get(&id).cloned(),
            _ => None,
        }
    }
}

/// Which records a report covers and how it groups them.
#[derive(Debug, Clone)]
pub struct UsageQuery {
    pub group: UsageDimension,
    pub split: Option<UsageDimension>,
    /// Only this project's tickets.
    pub project: Option<String>,
    /// Only these tickets (a ticket's current and earlier IDs); empty: all.
    pub tickets: Vec<String>,
    /// Jobs that ended at or after `from` and before `to`.
    pub from: Option<jiff::Timestamp>,
    pub to: Option<jiff::Timestamp>,
}

impl UsageQuery {
    pub fn new(group: UsageDimension) -> Self {
        UsageQuery { group, split: None, project: None, tickets: Vec::new(), from: None, to: None }
    }

    /// A query from text, as the REST endpoint and `lotar agent usage` take it: `since` and `until` are RFC 3339
    /// times or days (`2026-12-09`, UTC), `until` a day counting in full.
    pub fn parse(group: Option<&str>, split: Option<&str>, project: Option<&str>, since: Option<&str>, until: Option<&str>) -> AgentResult<Self> {
        let mut query = UsageQuery::new(group.map(UsageDimension::parse).transpose()?.unwrap_or(UsageDimension::Day));
        query.split = split.filter(|split| !split.trim().is_empty()).map(UsageDimension::parse).transpose()?;
        query.project = project.map(str::trim).filter(|project| !project.is_empty()).map(str::to_string);
        query.from = since.map(|value| time_bound(value, false)).transpose()?;
        query.to = until.map(|value| time_bound(value, true)).transpose()?;
        Ok(query)
    }

    fn covers(&self, record: &UsageRecord) -> bool {
        if let Some(project) = self.project.as_deref().filter(|project| !project.is_empty())
            && !record.project.as_deref().is_some_and(|own| own.eq_ignore_ascii_case(project))
        {
            return false;
        }
        if !self.tickets.is_empty() && !self.tickets.iter().any(|id| crate::storage::identity::aliases_match(id, &record.ticket_id)) {
            return false;
        }
        if self.from.is_some() || self.to.is_some() {
            let Ok(at) = record.finished_at.parse::<jiff::Timestamp>() else { return false };
            if self.from.is_some_and(|from| at < from) || self.to.is_some_and(|to| at >= to) {
                return false;
            }
        }
        true
    }
}

/// A time from an RFC 3339 timestamp or a UTC day; `end` turns a day into the next day's start.
pub fn time_bound(value: &str, end: bool) -> AgentResult<jiff::Timestamp> {
    let value = value.trim();
    if let Ok(at) = value.parse::<jiff::Timestamp>() {
        return Ok(at);
    }
    let day: jiff::civil::Date = value.parse().map_err(|_| format!("'{value}' is no time: use a day such as 2026-12-09 or an RFC 3339 time"))?;
    let day = if end { day.tomorrow().map_err(|err| err.to_string())? } else { day };
    jiff::tz::Offset::UTC.to_timestamp(day.to_datetime(jiff::civil::Time::midnight())).map_err(|err| err.to_string().into())
}

#[derive(Default)]
struct Sum {
    totals: AgentUsageTotals,
    tickets: HashSet<String>,
}

impl Sum {
    fn add(&mut self, record: &UsageRecord, ticket: &str, rework: bool) {
        let totals = &mut self.totals;
        totals.jobs += 1;
        match record.outcome.as_str() {
            "completed" => totals.completed += 1,
            "failed" => totals.failed += 1,
            "cancelled" => totals.cancelled += 1,
            "paused" => totals.paused += 1,
            _ => {}
        }
        totals.usage_limit_pauses += u64::from(record.usage_limit);
        totals.stalled += u64::from(record.stalled);
        totals.takeovers += u64::from(record.takeover);
        match record.round_kind.as_str() {
            "review" => totals.review_jobs += 1,
            "fix" => {
                totals.fix_jobs += 1;
                totals.rework_jobs += u64::from(rework);
            }
            "merge" => totals.merge_jobs += 1,
            _ => {}
        }
        let metered = record.input_tokens.is_some() || record.output_tokens.is_some();
        totals.metered_jobs += u64::from(metered);
        // A job without a turn, tokens or cost ran no agent (a merge that needed none, a run that failed to start).
        totals.agent_jobs += u64::from(metered || record.turns.is_some() || record.cost_usd.is_some());
        totals.reported_cost_jobs += u64::from(record.cost_usd.is_some());
        totals.input_tokens += record.input_tokens.unwrap_or(0);
        totals.cached_input_tokens += record.cached_input_tokens.unwrap_or(0);
        totals.cache_write_tokens += record.cache_write_tokens.unwrap_or(0);
        totals.output_tokens += record.output_tokens.unwrap_or(0);
        totals.turns += record.turns.unwrap_or(0);
        totals.cost_usd += record.cost_usd.unwrap_or(0.0);
        if let Some(price) = record.list_price_cost_usd {
            totals.list_price_cost_usd += price;
            totals.priced_jobs += 1;
        }
        totals.queued_secs += record.queued_secs.unwrap_or(0);
        totals.running_secs += record.running_secs.unwrap_or(0);
        self.tickets.insert(ticket.to_string());
    }

    fn finish(mut self) -> AgentUsageTotals {
        self.totals.tickets = self.tickets.len() as u64;
        self.totals
    }
}

/// Sum `records` as `query` asks. Rows come sorted by key, then split; sprint and release IDs by number.
/// `current_id` gives a ticket ID as it is today (DEV-183), so a moved ticket's jobs under an earlier ID group,
/// count and make rounds with its others.
pub fn report(records: &[UsageRecord], query: &UsageQuery, current_id: impl Fn(&str) -> String, memberships: &Memberships) -> AgentUsageReport {
    let tickets: Vec<String> = records.iter().map(|record| current_id(&record.ticket_id)).collect();
    let rework = rework_jobs(records, &tickets);
    let mut total = Sum::default();
    let mut groups: BTreeMap<(String, Option<String>), Sum> = BTreeMap::new();
    for (record, ticket) in records.iter().zip(&tickets).filter(|(record, _)| query.covers(record)) {
        let rework = rework.contains(record.job_id.as_str());
        total.add(record, ticket, rework);
        let key = (query.group.key(record, ticket, memberships), query.split.map(|split| split.key(record, ticket, memberships)));
        groups.entry(key).or_default().add(record, ticket, rework);
    }
    let mut report = AgentUsageReport {
        group: query.group.as_str().to_string(),
        split: query.split.map(|split| split.as_str().to_string()),
        totals: total.finish(),
        rows: groups
            .into_iter()
            .map(|((key, split), sum)| AgentUsageRow {
                label: memberships.label(query.group, &key),
                split_label: query.split.zip(split.as_deref()).and_then(|(dimension, split)| memberships.label(dimension, split)),
                key,
                split,
                totals: sum.finish(),
            })
            .collect(),
    };
    if query.group.is_membership() || query.split.is_some_and(UsageDimension::is_membership) {
        let split_order = |row: &AgentUsageRow| query.split.zip(row.split.as_deref()).map(|(dimension, split)| dimension.order(split));
        report.rows.sort_by_cached_key(|row| (query.group.order(&row.key), split_order(row)));
    }
    report
}

/// The fix jobs that ended after a review job of the same ticket ended: its review → fix rounds. The first fix
/// job of a ticket is often its implementation, so fix jobs alone overstate them. `tickets` holds each record's
/// ticket under its current ID, so a review before a move and a fix after it make a round.
fn rework_jobs<'a>(records: &'a [UsageRecord], tickets: &[String]) -> HashSet<&'a str> {
    let ended = |record: &UsageRecord| record.finished_at.parse::<jiff::Timestamp>().ok();
    let mut first_review: HashMap<&str, jiff::Timestamp> = HashMap::new();
    for (record, ticket) in records.iter().zip(tickets).filter(|(record, _)| record.round_kind == "review") {
        if let Some(at) = ended(record) {
            first_review.entry(ticket.as_str()).and_modify(|first| *first = (*first).min(at)).or_insert(at);
        }
    }
    records
        .iter()
        .zip(tickets)
        .filter(|(record, _)| record.round_kind == "fix")
        .filter(|(record, ticket)| ended(record).zip(first_review.get(ticket.as_str())).is_some_and(|(at, review)| at > *review))
        .map(|(record, _)| record.job_id.as_str())
        .collect()
}

/// The ticket's current ID and the IDs it had before moves (DEV-183), so its jobs from before a move count too.
/// `ticket` may be any of them.
pub fn ticket_and_earlier_ids(tasks_dir: &Path, ticket: &str) -> Vec<String> {
    let storage = crate::Storage::new(tasks_dir);
    match crate::services::task_service::TaskService::get(&storage, ticket, None) {
        Ok(task) => std::iter::once(task.id).chain(task.moved_from).collect(),
        Err(_) => vec![ticket.to_string()],
    }
}

/// The records of every logs folder the tasks folder's projects write to, priced at today's prices ([`price`]).
pub fn records_in(tasks_dir: &Path) -> Vec<UsageRecord> {
    let root = tasks_dir.parent().map(Path::to_path_buf).unwrap_or_else(|| tasks_dir.to_path_buf());
    let mut records: Vec<UsageRecord> = crate::services::agent_job_service::job_log_dirs(tasks_dir)
        .iter()
        .flat_map(|dir| load(&crate::services::agent_log_service::resolve_logs_dir(&root, dir)))
        .collect();
    let prices = model_prices(tasks_dir, &records);
    // A T3 Code instance id (`claudeAgent`) counts as its provider, by the folder's own registry (DEV-1208).
    let providers = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir));
    for record in &mut records {
        price(record, &prices);
        if let Some(provider) = record.provider.as_mut() {
            *provider = providers.canonical(provider).to_string();
        }
    }
    records
}

/// [`report`] over [`records_in`], with tickets under their current IDs and the folder's sprints and releases
/// when the query groups by them.
pub fn usage_report(tasks_dir: &Path, query: &UsageQuery) -> AgentUsageReport {
    let records = records_in(tasks_dir);
    let memberships = if query.group.is_membership() || query.split.is_some_and(UsageDimension::is_membership) {
        Memberships::load(tasks_dir, &records)
    } else {
        Memberships::default()
    };
    let moves = crate::storage::moves::MoveResolver::new(tasks_dir);
    report(&records, query, |id| moves.current(id), &memberships)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_types::AgentJobUsage;
    use crate::services::agent_log_service::{AgentLogService, JobLogEntry, JobLogHeader, JobStatusLine};

    fn header(job_id: &str, ticket_id: &str, profile: &str) -> JobLogHeader {
        JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: ticket_id.to_string(),
            runner: "t3".to_string(),
            created_at: "2026-12-01T10:00:00Z".to_string(),
            queued_at: Some("2026-12-01T09:58:00Z".to_string()),
            worktree_path: None,
            worktree_branch: None,
            model: Some("claude-opus-5-5".to_string()),
            effort: Some("medium".to_string()),
            agent_profile: Some(profile.to_string()),
            host: None,
        }
    }

    fn ended(status: &str, at: &str, usage: Option<AgentJobUsage>) -> JobStatusLine {
        JobStatusLine {
            status: status.to_string(),
            at: at.to_string(),
            exit_code: None,
            summary: None,
            usage,
            round_kind: None,
            session_id: None,
            worktree_path: None,
            worktree_branch: None,
            ticket_commit: None,
            agent_session: None,
            resumes_at: None,
        }
    }

    fn usage(input: u64, cached: u64, output: u64, price: f64) -> AgentJobUsage {
        AgentJobUsage {
            input_tokens: Some(input),
            cached_input_tokens: Some(cached),
            cache_write_tokens: Some(0),
            output_tokens: Some(output),
            provider: Some("claude".to_string()),
            list_price_cost_usd: Some(price),
            turns: Some(3),
            ..AgentJobUsage::default()
        }
    }

    /// Writes a job's log as a job does: header, started event, status line.
    fn run_job(root: &Path, job_id: &str, ticket_id: &str, profile: &str, status: JobStatusLine) {
        AgentLogService::init_log(root, Some("logs"), header(job_id, ticket_id, profile)).unwrap();
        let started = JobLogEntry {
            kind: "agent_job_started".to_string(),
            at: "2026-12-01T10:00:30Z".to_string(),
            message: None,
            sequence: None,
            tool: None,
            plan: None,
            transcript: None,
            question: None,
        };
        AgentLogService::append_event(root, Some("logs"), job_id, started).unwrap();
        AgentLogService::write_status_with_usage(root, Some("logs"), job_id, status).unwrap();
    }

    #[test]
    fn each_ended_job_adds_its_line_and_the_line_outlives_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_job(root, "job-a", "DEV-1", "fix", ended("completed", "2026-12-01T10:10:30Z", Some(usage(1000, 800, 50, 0.25))));
        run_job(root, "job-b", "DEV-1", "review-after-claude", ended("failed", "2026-12-02T08:00:00Z", None));
        let logs = root.join("logs");

        let records = load(&logs);
        assert_eq!(records.iter().map(|record| record.job_id.as_str()).collect::<Vec<_>>(), ["job-a", "job-b"]);
        let first = &records[0];
        assert_eq!(first.project.as_deref(), Some("DEV"));
        assert_eq!(first.round_kind, "fix");
        assert_eq!(first.provider.as_deref(), Some("claude"));
        assert_eq!((first.queued_secs, first.running_secs), (Some(120), Some(600)));
        assert_eq!((first.input_tokens, first.cached_input_tokens, first.list_price_cost_usd), (Some(1000), Some(800), Some(0.25)));
        assert_eq!((records[1].outcome.as_str(), records[1].round_kind.as_str()), ("failed", "review"));

        // Cleanup removes every log (keep_days 0 days old is past) but not the history.
        let history = crate::config::types::AgentJobHistoryConfig { keep_days: 0, max_mb: 1 };
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(86_400);
        let removed = crate::services::agent_log_service::prune_job_logs(&logs, &history, future, &mut |_| false);
        assert_eq!(removed.len(), 2);
        assert!(logs.join(HISTORY_FILE).exists());
        assert_eq!(load(&logs), records);
        // The folder still counts as logs only: its .gitignore keeps the history out of git.
        assert!(logs.join(".gitignore").exists());
    }

    #[test]
    fn a_folder_without_history_is_backfilled_once_from_its_logs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let logs = root.join("logs");
        // Logs from before the history existed: write them, then drop the history they created.
        run_job(root, "job-old", "DEV-2", "fix", ended("completed", "2026-11-20T10:00:00Z", Some(usage(10, 0, 5, 0.01))));
        AgentLogService::init_log(root, Some("logs"), header("job-running", "DEV-3", "fix")).unwrap();
        fs::remove_file(logs.join(HISTORY_FILE)).unwrap();

        let records = load(&logs);
        assert_eq!(records.iter().map(|record| record.job_id.as_str()).collect::<Vec<_>>(), ["job-old"], "a running job has no line yet");
        // A second load or a backfill doesn't add the lines again.
        backfill(&logs).unwrap();
        assert_eq!(fs::read_to_string(logs.join(HISTORY_FILE)).unwrap().lines().count(), 1);

        // The running job ends: one more line.
        AgentLogService::write_status_with_usage(root, Some("logs"), "job-running", ended("cancelled", "2026-11-21T10:00:00Z", None)).unwrap();
        assert_eq!(load(&logs).len(), 2);
    }

    #[test]
    fn a_line_cut_inside_a_character_hides_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_job(root, "job-a", "DEV-1", "fix", ended("completed", "2026-12-01T10:00:00Z", None));
        run_job(root, "job-b", "DEV-2", "fix", ended("completed", "2026-12-02T10:00:00Z", None));
        let logs = root.join("logs");
        let mut history = b"{\"job_id\":\"caf\xc3\n".to_vec();
        history.extend(fs::read(logs.join(HISTORY_FILE)).unwrap());
        fs::write(logs.join(HISTORY_FILE), history).unwrap();
        assert_eq!(load(&logs).iter().map(|record| record.job_id.as_str()).collect::<Vec<_>>(), ["job-a", "job-b"]);
    }

    /// DEV-1618: a cut line in the job's log doesn't hide its end, and one in the history doesn't take the next job's line.
    #[test]
    fn a_job_ending_after_a_cut_line_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let logs = root.join("logs");
        let cut = |path: &Path| {
            let mut text = fs::read(path).unwrap();
            text.extend_from_slice(b"{\"type\":\"caf\xc3");
            fs::write(path, text).unwrap();
        };
        run_job(root, "job-a", "DEV-1", "fix", ended("completed", "2026-12-01T10:00:00Z", None));
        cut(&logs.join(HISTORY_FILE));
        AgentLogService::init_log(root, Some("logs"), header("job-b", "DEV-2", "fix")).unwrap();
        cut(&logs.join("job-b.jsonl"));
        AgentLogService::write_status_with_usage(root, Some("logs"), "job-b", ended("completed", "2026-12-02T10:00:00Z", None)).unwrap();
        assert_eq!(load(&logs).iter().map(|record| record.job_id.as_str()).collect::<Vec<_>>(), ["job-a", "job-b"]);
    }

    #[test]
    fn a_job_ending_twice_counts_its_last_line() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut paused = ended("paused", "2026-12-01T11:00:00Z", Some(usage(100, 0, 10, 0.05)));
        paused.resumes_at = Some("2026-12-01T16:00:00Z".to_string());
        run_job(root, "job-p", "DEV-4", "fix", paused);
        let records = load(&root.join("logs"));
        assert!(records[0].usage_limit);
        AgentLogService::write_status_with_usage(root, Some("logs"), "job-p", ended("completed", "2026-12-01T17:00:00Z", Some(usage(300, 0, 30, 0.15))))
            .unwrap();
        let records = load(&root.join("logs"));
        assert_eq!(records.len(), 1);
        assert_eq!((records[0].outcome.as_str(), records[0].usage_limit, records[0].input_tokens), ("completed", false, Some(300)));
    }

    #[test]
    fn stalls_and_takeovers_are_read_from_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        AgentLogService::init_log(root, Some("logs"), header("job-t", "DEV-5", "fix")).unwrap();
        let stalled = JobLogEntry {
            kind: "agent_job_stalled".to_string(),
            at: "2026-12-01T10:05:00Z".to_string(),
            message: None,
            sequence: None,
            tool: None,
            plan: None,
            transcript: None,
            question: None,
        };
        AgentLogService::append_event(root, Some("logs"), "job-t", stalled).unwrap();
        // As run_inputs::takeover_inputs writes them.
        let inputs = crate::api_types::AgentJobRunInputs {
            at: "2026-12-01T10:00:00Z".to_string(),
            prompt: "User request:\nGo on".to_string(),
            sections: vec![crate::api_types::AgentJobPromptSection { heading: "User request".to_string(), start: 0, length: 19 }],
            instructions_source: Default::default(),
            settings: crate::api_types::AgentJobRunSettings {
                session: Some(crate::api_types::AgentJobRunSession { name: "lotar-x".to_string(), mode: "taken_over".to_string(), configured: None }),
                provider: Some("claudeAgent".to_string()),
                ..Default::default()
            },
            env: Vec::new(),
        };
        AgentLogService::append_run_inputs(root, Some("logs"), "job-t", inputs).unwrap();
        AgentLogService::write_status_with_usage(root, Some("logs"), "job-t", ended("failed", "2026-12-01T10:30:00Z", None)).unwrap();
        let record = &load(&root.join("logs"))[0];
        assert!(record.stalled && record.takeover, "{record:?}");
        // The folder's provider registry reads the instance id as its provider.
        let tasks_dir = root.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent_logs_dir: logs\n").unwrap();
        let read = records_in(&tasks_dir);
        assert_eq!(read[0].provider.as_deref(), Some("claude"), "T3 Code's claudeAgent is the claude provider");
        assert_eq!(record.running_secs, Some(1800), "no started event: the run counts from the header");
    }

    fn record(job_id: &str, ticket_id: &str, finished_at: &str, kind: &str, outcome: &str, price: Option<f64>) -> UsageRecord {
        UsageRecord {
            job_id: job_id.to_string(),
            ticket_id: ticket_id.to_string(),
            project: crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project),
            finished_at: finished_at.to_string(),
            started_at: finished_at.to_string(),
            round_kind: kind.to_string(),
            runner: "t3".to_string(),
            model: Some("opus".to_string()),
            outcome: outcome.to_string(),
            input_tokens: Some(100),
            cached_input_tokens: Some(60),
            output_tokens: Some(10),
            list_price_cost_usd: price,
            ..UsageRecord::default()
        }
    }

    fn same_id(id: &str) -> String {
        id.to_string()
    }

    #[test]
    fn reports_group_split_and_filter() {
        let records = vec![
            record("j1", "DEV-1", "2026-12-07T23:59:00Z", "fix", "completed", Some(1.0)),
            record("j2", "DEV-1", "2026-12-08T00:01:00Z", "review", "completed", Some(0.5)),
            record("j3", "OPS-1", "2026-12-08T10:00:00Z", "fix", "failed", None),
            record("j4", "DEV-2", "2026-12-14T10:00:00Z", "fix", "completed", Some(2.0)),
        ];

        let mut query = UsageQuery::new(UsageDimension::Day);
        query.split = Some(UsageDimension::Project);
        let by_day = report(&records, &query, same_id, &Memberships::default());
        let keys: Vec<(&str, Option<&str>)> = by_day.rows.iter().map(|row| (row.key.as_str(), row.split.as_deref())).collect();
        assert_eq!(keys, [("2026-12-07", Some("DEV")), ("2026-12-08", Some("DEV")), ("2026-12-08", Some("OPS")), ("2026-12-14", Some("DEV"))]);
        assert_eq!(by_day.totals.jobs, 4);
        assert_eq!((by_day.totals.priced_jobs, by_day.totals.list_price_cost_usd), (3, 3.5));
        assert_eq!((by_day.totals.tickets, by_day.totals.failed, by_day.totals.fix_jobs, by_day.totals.review_jobs), (3, 1, 3, 1));
        assert_eq!((by_day.totals.input_tokens, by_day.totals.cached_input_tokens, by_day.totals.metered_jobs), (400, 240, 4));

        // Weeks start on Monday: 2026-12-07 is one.
        let by_week = report(&records, &UsageQuery::new(UsageDimension::Week), same_id, &Memberships::default());
        assert_eq!(by_week.rows.iter().map(|row| (row.key.as_str(), row.totals.jobs)).collect::<Vec<_>>(), [("2026-12-07", 3), ("2026-12-14", 1)]);

        let mut dev_in_range = UsageQuery::new(UsageDimension::Ticket);
        dev_in_range.project = Some("dev".to_string());
        dev_in_range.from = Some("2026-12-08T00:00:00Z".parse().unwrap());
        dev_in_range.to = Some("2026-12-14T10:00:00Z".parse().unwrap());
        let tickets = report(&records, &dev_in_range, same_id, &Memberships::default());
        assert_eq!(tickets.rows.iter().map(|row| (row.key.as_str(), row.totals.jobs)).collect::<Vec<_>>(), [("DEV-1", 1)], "the end is exclusive");

        let mut one_ticket = UsageQuery::new(UsageDimension::Kind);
        one_ticket.tickets = vec!["DEV-1".to_string()];
        let kinds = report(&records, &one_ticket, same_id, &Memberships::default());
        assert_eq!(kinds.rows.iter().map(|row| (row.key.as_str(), row.totals.list_price_cost_usd)).collect::<Vec<_>>(), [("fix", 1.0), ("review", 0.5)]);

        assert!(UsageDimension::parse("colour").is_err_and(|err| err.to_string().contains("day, week")));

        let parsed = UsageQuery::parse(Some("model"), Some("outcome"), Some("DEV"), Some("2026-12-08"), Some("2026-12-08")).unwrap();
        assert_eq!((parsed.group, parsed.split, parsed.project.as_deref()), (UsageDimension::Model, Some(UsageDimension::Outcome), Some("DEV")));
        assert_eq!(report(&records, &parsed, same_id, &Memberships::default()).totals.jobs, 1, "a day as `until` counts in full; j3 is OPS");
        assert!(UsageQuery::parse(None, None, None, Some("yesterday"), None).is_err());
    }

    #[test]
    fn a_fix_round_is_a_fix_job_after_a_review() {
        let records = vec![
            record("implement", "DEV-1", "2026-12-07T10:00:00Z", "fix", "completed", None),
            record("review", "DEV-1", "2026-12-07T11:00:00Z", "review", "completed", None),
            record("rework", "DEV-1", "2026-12-07T12:00:00Z", "fix", "completed", None),
            record("other", "DEV-2", "2026-12-07T13:00:00Z", "fix", "completed", None),
        ];
        let mut query = UsageQuery::new(UsageDimension::Ticket);
        query.from = Some("2026-12-07T11:30:00Z".parse().unwrap());
        let tickets = report(&records, &query, same_id, &Memberships::default());
        let rounds: Vec<(&str, u64, u64)> = tickets.rows.iter().map(|row| (row.key.as_str(), row.totals.fix_jobs, row.totals.rework_jobs)).collect();
        assert_eq!(rounds, [("DEV-1", 1, 1), ("DEV-2", 1, 0)], "a review before the period still makes a fix in it a round");
    }

    #[test]
    fn a_moved_tickets_earlier_jobs_count_under_its_current_id() {
        // OPS-3 moved to DEV-7: reviewed as OPS-3, fixed as DEV-7.
        let records = vec![
            record("implement", "OPS-3", "2026-12-07T10:00:00Z", "fix", "completed", Some(1.0)),
            record("review", "OPS-3", "2026-12-07T11:00:00Z", "review", "completed", Some(0.5)),
            record("rework", "DEV-7", "2026-12-07T12:00:00Z", "fix", "completed", Some(2.0)),
        ];
        let current = |id: &str| if id == "OPS-3" { "DEV-7".to_string() } else { id.to_string() };
        let tickets = report(&records, &UsageQuery::new(UsageDimension::Ticket), current, &Memberships::default());
        let rows: Vec<(&str, u64, u64, f64)> =
            tickets.rows.iter().map(|row| (row.key.as_str(), row.totals.jobs, row.totals.rework_jobs, row.totals.list_price_cost_usd)).collect();
        assert_eq!(rows, [("DEV-7", 3, 1, 3.5)], "the review before the move and the fix after it make a round");
        assert_eq!(tickets.totals.tickets, 1);

        let unresolved = report(&records, &UsageQuery::new(UsageDimension::Ticket), same_id, &Memberships::default());
        assert_eq!(unresolved.totals.rework_jobs, 0, "without the move they are two tickets");
    }

    /// DEV-1465: Antigravity lines from before the fix held uncached input only; they read back with the cache.
    #[test]
    fn old_antigravity_lines_read_back_with_their_cached_input() {
        let dir = tempfile::tempdir().unwrap();
        let line = |job: &str, runner: &str, input: u64, cached: u64| {
            let record = UsageRecord {
                job_id: job.to_string(),
                runner: runner.to_string(),
                input_tokens: Some(input),
                cached_input_tokens: Some(cached),
                cache_write_tokens: Some(0),
                output_tokens: Some(10),
                ..record(job, "DEV-1", "2026-12-01T10:00:00Z", "review", "completed", None)
            };
            serde_json::to_string(&record).unwrap() + "\n"
        };
        let text = line("old", "antigravity", 70, 446) + &line("new", "antigravity", 516, 446) + &line("copilot", "copilot", 70, 446);
        fs::write(dir.path().join(HISTORY_FILE), text).unwrap();
        let inputs: Vec<(String, Option<u64>)> = load(dir.path()).into_iter().map(|record| (record.job_id, record.input_tokens)).collect();
        assert_eq!(inputs, [("old".to_string(), Some(516)), ("new".to_string(), Some(516)), ("copilot".to_string(), Some(70))]);
    }

    /// DEV-1465: reports price jobs at today's prices from their tokens; the saved price counts where none applies.
    #[test]
    fn jobs_are_priced_at_todays_prices() {
        let rate = crate::config::types::AgentModelPrice { input: Some(1.0), cache_read: Some(0.1), cache_write: Some(2.0), output: Some(10.0) };
        let prices: ModelPrices = [(Some("DEV".to_string()), [("opus".to_string(), rate)].into_iter().collect())].into_iter().collect();
        // 40 uncached + 60 cached in, 10 out: 40 × 1 + 60 × 0.1 + 10 × 10 = 146 per million.
        let mut unpriced = record("j1", "DEV-1", "2026-12-01T10:00:00Z", "fix", "completed", None);
        price(&mut unpriced, &prices);
        assert!((unpriced.list_price_cost_usd.unwrap() - 0.000_146).abs() < 1e-12, "{unpriced:?}");
        let mut saved = record("j2", "OPS-1", "2026-12-01T10:00:00Z", "fix", "completed", Some(0.5));
        price(&mut saved, &prices);
        assert_eq!(saved.list_price_cost_usd, Some(0.5), "no price in OPS: the saved one stays");
        let mut no_tokens = UsageRecord { input_tokens: None, ..record("j3", "DEV-1", "2026-12-01T10:00:00Z", "fix", "completed", None) };
        price(&mut no_tokens, &prices);
        assert_eq!(no_tokens.list_price_cost_usd, None);
    }

    /// DEV-1465: jobs without a turn ran no agent; coverage counts over the jobs that did.
    #[test]
    fn coverage_counts_jobs_where_an_agent_ran() {
        let mut merge = record("merge", "DEV-1", "2026-12-01T10:00:00Z", "merge", "completed", None);
        (merge.input_tokens, merge.cached_input_tokens, merge.output_tokens) = (None, None, None);
        let mut t3 = merge.clone();
        (t3.job_id, t3.round_kind, t3.turns) = ("t3".to_string(), "fix".to_string(), Some(2));
        let claude = UsageRecord { cost_usd: Some(0.25), ..record("claude", "DEV-1", "2026-12-01T10:00:00Z", "review", "completed", None) };
        let totals = report(&[merge, t3, claude], &UsageQuery::new(UsageDimension::Kind), same_id, &Memberships::default()).totals;
        assert_eq!((totals.jobs, totals.agent_jobs, totals.metered_jobs, totals.reported_cost_jobs, totals.cost_usd), (3, 2, 1, 1, 0.25));
    }

    /// DEV-1297: a job counts toward its ticket's sprint that had started when it ended, and its ticket's release.
    #[test]
    fn groups_by_sprint_and_release() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = dir.path();
        let write = |path: &str, text: &str| {
            let path = tasks.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("DEV/1.yml", "title: One\nstatus: Todo\nreleases: [7]\n");
        write("DEV/2.yml", "title: Two\nstatus: Todo\n");
        write("@releases/7.yml", "version: 1.2.0\n");
        // OLD-1 moved to NEW-1; sprint 2 still lists it under its old ID.
        write("OLD/1.yml", "title: Moved\nstatus: Todo\nmoved_to: NEW-1\n");
        write("NEW/1.yml", "title: Moved\nstatus: Todo\nreleases: [7]\nmoved_from: [OLD-1]\n");
        // DEV-1 was carried over from sprint 2 into sprint 10; DEV-2 sits in sprint 10 only.
        write("@sprints/2.yml", "plan:\n  label: Early\nactual:\n  started_at: 2026-12-01T00:00:00Z\ntasks:\n- id: DEV-1\n- id: OLD-1\n");
        write("@sprints/10.yml", "plan:\n  starts_at: 2026-12-08T00:00:00Z\ntasks:\n- id: DEV-1\n- id: DEV-2\n");
        let records = vec![
            record("j1", "DEV-1", "2026-12-03T10:00:00Z", "fix", "completed", Some(1.0)),
            record("j2", "DEV-1", "2026-12-09T10:00:00Z", "review", "completed", Some(0.5)),
            record("j3", "DEV-2", "2026-12-05T10:00:00Z", "fix", "completed", Some(2.0)),
            record("j4", "OPS-1", "2026-12-09T10:00:00Z", "fix", "failed", Some(4.0)),
            record("j5", "OLD-1", "2026-12-04T10:00:00Z", "fix", "completed", Some(0.25)),
        ];
        let memberships = Memberships::load(tasks, &records);

        let sprints = report(&records, &UsageQuery::new(UsageDimension::Sprint), same_id, &memberships);
        let rows: Vec<(&str, Option<&str>, u64, f64)> =
            sprints.rows.iter().map(|row| (row.key.as_str(), row.label.as_deref(), row.totals.jobs, row.totals.list_price_cost_usd)).collect();
        assert_eq!(
            rows,
            [("2", Some("Early"), 2, 1.25), ("10", Some("Sprint 10"), 2, 2.5), ("(none)", None, 1, 4.0)],
            "j1 ran in sprint 2, j2 after sprint 10 began; j3 before any of DEV-2's sprints began counts in its lowest; \
             j5 of the moved ticket counts in sprint 2; IDs sort as numbers"
        );
        assert_eq!(sprints.rows.iter().map(|row| row.totals.jobs).sum::<u64>(), sprints.totals.jobs, "each job counts once");

        let releases = report(&records, &UsageQuery::new(UsageDimension::Release), same_id, &memberships);
        let rows: Vec<(&str, Option<&str>, u64)> = releases.rows.iter().map(|row| (row.key.as_str(), row.label.as_deref(), row.totals.jobs)).collect();
        assert_eq!(rows, [("7", Some("1.2.0"), 3), ("(none)", None, 2)], "j5 counts toward the release of the ticket OLD-1 became");

        let mut split = UsageQuery::new(UsageDimension::Project);
        split.split = Some(UsageDimension::Sprint);
        let split = report(&records, &split, same_id, &memberships);
        let rows: Vec<(&str, Option<&str>, Option<&str>)> =
            split.rows.iter().map(|row| (row.key.as_str(), row.split.as_deref(), row.split_label.as_deref())).collect();
        assert_eq!(
            rows,
            [("DEV", Some("2"), Some("Early")), ("DEV", Some("10"), Some("Sprint 10")), ("OLD", Some("2"), Some("Early")), ("OPS", Some("(none)"), None)]
        );
    }
}
