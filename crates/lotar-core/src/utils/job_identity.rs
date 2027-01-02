//! Who a write comes from, when lotar knows it (DEV-2516): the agent job
//! whose identity the caller proved, or a person at a terminal or in the web
//! UI. A job's identity gives its writes their author, whatever name the
//! caller sends, and `agent.job_limits` says what such a write may change.
//! A local service proves itself with a key, for the names it may speak for
//! (DEV-2528).
//!
//! The caller is this thread's, set where a command, an MCP call or a REST
//! request begins. What lotar does by itself as a consequence (automation,
//! epics, sync) runs without one: see [`own_work`].

mod filed;

pub(crate) use filed::written;
pub use filed::{mark_started, record_filed};

use crate::storage::task::Task;
use crate::types::{TaskComment, TaskRelationships, eq_letters};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What `agent.job_limits.allow` can open for a profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPermission {
    /// Change, archive, move and delete other tickets.
    Tickets,
    /// Set and remove the guarded tags.
    Tags,
    /// Set the guarded fields.
    Fields,
    /// Assign agents to tickets, and start and steer jobs.
    Agents,
    /// Change everything else: sprints, releases, config, automation, sync.
    Workspace,
}

/// What a job's writes may change, from the project's config.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobLimits {
    pub tags: Vec<String>,
    pub fields: Vec<String>,
    pub allow: BTreeSet<JobPermission>,
}

impl JobLimits {
    fn allows(&self, permission: JobPermission) -> bool {
        self.allow.contains(&permission)
    }

    fn guards_tag(&self, tag: &str) -> bool {
        !self.allows(JobPermission::Tags) && self.tags.iter().any(|guarded| eq_letters(guarded.trim(), tag.trim()))
    }

    fn guards_field(&self, field: &str) -> bool {
        !self.allows(JobPermission::Fields) && self.fields.iter().any(|guarded| eq_letters(stored_name(guarded), stored_name(field)))
    }
}

/// The agent job a write comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobCaller {
    pub job: String,
    pub ticket: String,
    pub tasks_dir: PathBuf,
    /// The name its comments, tickets and history carry.
    pub agent: String,
    /// Its token matched the record lotar keeps of the job. A process that
    /// can't read the records only knows what the job's own file says.
    pub verified: bool,
    /// The job is over: its identity names nobody any more.
    pub ended: bool,
    /// The job's own process writes, so its variables and `--config` are the
    /// job's choice; a request's job writes with the server's.
    pub own_process: bool,
    /// Where lotar notes the tickets the job filed; `None` when it can't tell.
    pub filed: Option<PathBuf>,
    /// `None` when the project sets no limits.
    pub limits: Option<JobLimits>,
}

/// A local service that proved itself with its key (DEV-2528).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServiceCaller {
    pub name: String,
    /// The names its writes are verified for.
    pub users: Vec<String>,
}

#[derive(Clone, Debug)]
enum Caller {
    Job(Arc<JobCaller>),
    Person,
    Service(Arc<ServiceCaller>),
}

thread_local! {
    static CALLER: RefCell<Option<Caller>> = const { RefCell::new(None) };
}

/// Puts the thread's former caller back when it drops.
#[must_use = "the caller holds only while the guard lives"]
pub struct Guard {
    previous: Option<Caller>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CALLER.with(|caller| caller.replace(previous));
    }
}

fn replace(next: Option<Caller>) -> Guard {
    Guard { previous: CALLER.with(|caller| caller.replace(next)) }
}

/// This thread's writes come from `job` until the guard drops.
pub fn act_as_job(job: JobCaller) -> Guard {
    replace(Some(Caller::Job(Arc::new(job))))
}

/// This thread's writes come from a person, at a terminal or in the web UI.
pub fn act_as_person() -> Guard {
    replace(Some(Caller::Person))
}

/// This thread's writes come from `service` until the guard drops.
pub fn act_as_service(service: ServiceCaller) -> Guard {
    replace(Some(Caller::Service(Arc::new(service))))
}

/// What this thread writes until the guard drops is lotar's own work, not
/// the caller's: no limit holds for it and it verifies no actor.
pub fn own_work() -> Guard {
    replace(None)
}

/// The job this thread's writes come from.
pub fn job() -> Option<Arc<JobCaller>> {
    CALLER.with(|caller| match caller.borrow().as_ref() {
        Some(Caller::Job(job)) => Some(Arc::clone(job)),
        _ => None,
    })
}

/// The name the caller's running job writes under.
pub fn agent_name() -> Option<String> {
    job().filter(|job| !job.ended && !job.agent.is_empty()).map(|job| job.agent.clone())
}

/// Whether a person's own terminal or the web UI writes.
pub fn is_person() -> bool {
    CALLER.with(|caller| matches!(caller.borrow().as_ref(), Some(Caller::Person)))
}

/// Whether a service that proved itself writes.
pub fn is_service() -> bool {
    CALLER.with(|caller| matches!(caller.borrow().as_ref(), Some(Caller::Service(_))))
}

/// Whether lotar knows who writes as `actor`: a running job by its token, a
/// person, or a service that may speak for that name.
pub fn actor_verified(actor: Option<&str>) -> bool {
    CALLER.with(|caller| match caller.borrow().as_ref() {
        Some(Caller::Job(job)) => job.verified && !job.ended,
        Some(Caller::Person) => true,
        Some(Caller::Service(service)) => {
            actor.map(str::trim).filter(|name| !name.is_empty()).is_some_and(|name| service.users.iter().any(|user| eq_letters(user.trim(), name)))
        }
        None => false,
    })
}

/// The caller's job with the limits that hold for it, an error when it is over.
fn limited() -> Result<Option<Arc<JobCaller>>, String> {
    match job().filter(|job| job.limits.is_some()) {
        Some(job) if job.ended => Err(ended_message(&job)),
        job => Ok(job),
    }
}

fn ended_message(job: &JobCaller) -> String {
    let name = if job.job.is_empty() { "This agent job".to_string() } else { format!("Agent job {}", job.job) };
    format!("{name} is over, and so is its identity: nothing was changed. Reading still works")
}

impl JobCaller {
    fn refusal(&self, what: &str, instead: &str) -> String {
        format!("Agent job {} works on {} and may not {what}. {instead}", self.job, self.ticket)
    }

    fn may(&self, permission: JobPermission) -> bool {
        self.limits.as_ref().is_none_or(|limits| limits.allows(permission))
    }

    fn owns(&self, root: &Path, id: &str) -> bool {
        let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        crate::storage::identity::aliases_match(&self.ticket, id) && canonical(&self.tasks_dir) == canonical(root)
    }

    /// An assignee that starts an agent, other than the job's own name.
    fn starts_agent(&self, assignee: Option<&str>) -> bool {
        assignee.is_some_and(|name| name.trim().starts_with('@') && !eq_letters(name.trim(), &self.agent)) && !self.may(JobPermission::Agents)
    }

    fn refuse_agent(&self, id: &str, assignee: &str) -> String {
        self.refusal(
            &format!("assign the agent {assignee} to {id}"),
            "Say in a comment which agent should take it and why; a person or an automation rule assigns it",
        )
    }

    fn check_assignee(&self, id: &str, before: Option<&str>, after: Option<&str>) -> Result<(), String> {
        match after.filter(|_| before != after) {
            Some(name) if self.starts_agent(Some(name)) => Err(self.refuse_agent(id, name)),
            _ => Ok(()),
        }
    }

    fn check_tags(&self, id: &str, before: &[String], after: &[String]) -> Result<(), String> {
        let Some(limits) = self.limits.as_ref() else { return Ok(()) };
        let changed = |from: &[String], to: &[String]| {
            to.iter().find(|tag| limits.guards_tag(tag) && !from.iter().any(|other| eq_letters(other.trim(), tag.trim()))).cloned()
        };
        let (verb, tag) = match (changed(before, after), changed(after, before)) {
            (Some(tag), _) => ("set", tag),
            (None, Some(tag)) => ("remove", tag),
            (None, None) => return Ok(()),
        };
        Err(self.refusal(&format!("{verb} the tag {tag} on {id}"), "It starts or approves work: ask for it in a comment"))
    }

    fn check_fields(&self, id: &str, before: &Task, after: &Task) -> Result<(), String> {
        let Some(limits) = self.limits.as_ref().filter(|limits| !limits.allows(JobPermission::Fields)) else { return Ok(()) };
        for field in &limits.fields {
            if field_value(before, field) != field_value(after, field) {
                return Err(self.refuse_field(id, field));
            }
        }
        Ok(())
    }

    fn refuse_field(&self, id: &str, field: &str) -> String {
        self.refusal(&format!("change the field {field} of {id}"), "Ask for it in a comment")
    }

    /// Whether the limits guard `field` from this job.
    fn guards_field(&self, field: &str) -> bool {
        self.limits.as_ref().is_some_and(|limits| limits.guards_field(field))
    }

    /// Comments stay as they are, except the agent's own, and new ones carry its name.
    fn check_comments(&self, id: &str, before: &[TaskComment], after: &[TaskComment]) -> Result<(), String> {
        let own = |comment: &TaskComment| comment.author.as_deref().is_some_and(|author| eq_letters(author, &self.agent));
        let kept =
            before.iter().enumerate().all(|(index, comment)| after.get(index).map_or_else(|| own(comment), |now| now == comment || (own(comment) && own(now))));
        if !kept {
            return Err(self.refusal(&format!("change a comment of someone else on {id}"), "Add a comment of your own"));
        }
        if !after.iter().skip(before.len()).all(own) {
            return Err(self.refusal(&format!("comment on {id} under another name"), &format!("Its comments are by {}", self.agent)));
        }
        Ok(())
    }
}

/// A field's name as a ticket stores it: the type is also known as `task_type`.
fn stored_name(field: &str) -> &str {
    let field = field.trim();
    if field.eq_ignore_ascii_case("task_type") { "type" } else { field }
}

/// A field's value by the name the config uses: a built-in one or a custom one.
fn field_value(task: &Task, field: &str) -> Option<serde_yaml_ng::Value> {
    let field = stored_name(field);
    if let Some((_, value)) = task.custom_fields.iter().find(|(name, _)| eq_letters(name, field)) {
        return serde_yaml_ng::to_value(value).ok();
    }
    let task = serde_yaml_ng::to_value(task).ok()?;
    task.as_mapping()?.iter().find(|(name, _)| name.as_str().is_some_and(|name| name.eq_ignore_ascii_case(field))).map(|(_, value)| value.clone())
}

/// Each link as kind and ticket.
fn links(relationships: &TaskRelationships) -> BTreeSet<(String, String)> {
    let Ok(serde_json::Value::Object(kinds)) = serde_json::to_value(relationships) else { return BTreeSet::new() };
    let mut links = BTreeSet::new();
    for (kind, value) in kinds {
        match value {
            serde_json::Value::Array(items) => {
                links.extend(items.into_iter().map(|item| (kind.clone(), item.as_str().map_or_else(|| item.to_string(), str::to_string))));
            }
            value => {
                links.insert((kind, value.as_str().map_or_else(|| value.to_string(), str::to_string)));
            }
        }
    }
    links
}

const COMMENT_INSTEAD: &str = "Comment on it, link it, or file a ticket of your own";
const STARTED: &str = "a job has started on it";

impl JobCaller {
    /// Whether the job may still correct `id`, a ticket it filed and nobody
    /// has touched since: `before` is what the ticket holds.
    fn check_filed(&self, root: &Path, id: &str, before: &Task) -> Result<(), String> {
        let why = match filed::state(self, root, id, before) {
            filed::State::Unchanged => return Ok(()),
            filed::State::NotFiled => return Err(self.refusal(&format!("change {id}"), COMMENT_INSTEAD)),
            filed::State::Changed => "someone else has changed it since",
            filed::State::Started => STARTED,
        };
        Err(self.refuse_filed(id, why))
    }

    fn refuse_filed(&self, id: &str, why: &str) -> String {
        self.refusal(&format!("change {id}"), &format!("The job filed it, but {why}. Comment on it instead"))
    }
}

/// Whether the caller may write `after` where the ticket `id` holds `before`.
pub fn check_change(root: &Path, id: &str, before: &Task, after: &Task) -> Result<(), String> {
    let Some(job) = limited()? else { return Ok(()) };
    filed::forget(id);
    if before == after {
        return Ok(());
    }
    job.check_comments(id, &before.comments, &after.comments)?;
    if before.reporter != after.reporter {
        return Err(job.refusal(&format!("change who reported {id}"), "Say it in a comment"));
    }
    job.check_assignee(id, before.assignee.as_deref(), after.assignee.as_deref())?;
    job.check_tags(id, &before.tags, &after.tags)?;
    job.check_fields(id, before, after)?;
    if job.may(JobPermission::Tickets) {
        return Ok(());
    }
    if before.deleted_at != after.deleted_at || before.moved_to != after.moved_to {
        return Err(job.refusal(&format!("delete, restore or move {id}"), "Ask for it in a comment"));
    }
    if job.owns(root, id) {
        return Ok(());
    }
    // A link of the job's own ticket has its other half here.
    let (old, new) = (links(&before.relationships), links(&after.relationships));
    let mut same = after.clone();
    same.comments.clone_from(&before.comments);
    same.relationships.clone_from(&before.relationships);
    same.history.clone_from(&before.history);
    same.modified.clone_from(&before.modified);
    same.archived = before.archived;
    if job.may(JobPermission::Workspace) {
        same.sprints.clone_from(&before.sprints);
    }
    if !old.difference(&new).all(|(_, target)| crate::storage::identity::aliases_match(target, &job.ticket)) {
        return Err(job.refusal(&format!("change {id}"), COMMENT_INSTEAD));
    }
    if same != *before {
        job.check_filed(root, id, before)?;
        filed::expect(&job, root, id, after);
    }
    Ok(())
}

/// Whether the caller may ask for these changes of status and assignee, also
/// where a running job holds them back until it ends. `held` names the fields
/// the write changes in what is held back, whatever their values: a cleared
/// assignee too. [`check_change`] never sees those, so the guarded ones are
/// refused here.
pub fn check_status_and_assignee(root: &Path, id: &str, before: &Task, status: Option<&str>, assignee: Option<&str>, held: &[&str]) -> Result<(), String> {
    let Some(job) = limited()? else { return Ok(()) };
    job.check_assignee(id, before.assignee.as_deref(), assignee)?;
    if let Some(field) = held.iter().find(|field| job.guards_field(field)) {
        return Err(job.refuse_field(id, field));
    }
    let changes = !held.is_empty()
        || status.is_some_and(|status| status != before.status.as_str())
        || assignee.is_some_and(|name| before.assignee.as_deref() != Some(name));
    if changes && !job.owns(root, id) && !job.may(JobPermission::Tickets) {
        job.check_filed(root, id, before)?;
        if !held.is_empty() {
            return Err(job.refuse_filed(id, STARTED));
        }
    }
    Ok(())
}

/// Whether the caller may assign `@profile`, which no agent profile has as its
/// name. Not a question of permission: a job that may assign agents meant one.
pub fn check_unknown_agent(profile: &str) -> Result<(), String> {
    let Some(job) = limited()? else { return Ok(()) };
    let why = format!("assign @{profile}: no agent profile has that name");
    Err(job.refusal(&why, "Write a person's name without the @"))
}

/// Whether the caller may put `id` into sprints or take it out of them: the
/// sprint's file holds its members, so [`check_change`] doesn't see it.
pub fn check_sprints(root: &Path, id: &str) -> Result<(), String> {
    let Some(job) = limited()? else { return Ok(()) };
    if job.guards_field("sprints") {
        return Err(job.refuse_field(id, "sprints"));
    }
    if job.owns(root, id) || job.may(JobPermission::Tickets) || job.may(JobPermission::Workspace) {
        return Ok(());
    }
    Err(job.refusal(&format!("change the sprints of {id}"), "Ask for it in a comment"))
}

/// What a new ticket asks for, before the project's defaults fill the rest in.
pub struct Requested<'a> {
    pub assignee: Option<&'a str>,
    pub reporter: Option<&'a str>,
    pub tags: &'a [String],
    /// Every field the caller names, built-in and custom. Without the title,
    /// which each ticket needs, and the reporter, which has its own check.
    pub fields: Vec<&'a str>,
}

/// Whether the caller's job may not set `field`. A new ticket then gets the
/// project's default, and no value is taken from the job's branch or folder.
pub fn guards_field(field: &str) -> bool {
    job().and_then(|job| job.limits.as_ref().map(|limits| limits.guards_field(field))).unwrap_or(false)
}

/// Whether the default of `field` comes from the config files alone: the
/// caller's job may not choose the value, and would with its own variables.
pub fn pins_default(field: &str) -> bool {
    let Some(job) = job().filter(|job| job.own_process) else { return false };
    job.limits.as_ref().is_some_and(|limits| {
        limits.guards_field(field)
            || match field {
                "tags" => !limits.tags.is_empty() && !limits.allows(JobPermission::Tags),
                "assignee" => !limits.allows(JobPermission::Agents),
                _ => false,
            }
    })
}

/// Whether the caller may file this ticket.
pub fn check_new(requested: &Requested<'_>) -> Result<(), String> {
    let Some(job) = limited()? else { return Ok(()) };
    let id = "a new ticket";
    job.check_assignee(id, None, requested.assignee)?;
    job.check_tags(id, &[], requested.tags)?;
    if let Some(field) = job.limits.as_ref().and_then(|limits| requested.fields.iter().find(|field| limits.guards_field(field))) {
        return Err(job.refusal(&format!("set the field {field} on {id}"), "File it without and say in its description what you suggest"));
    }
    if requested.reporter.is_some_and(|name| !name.trim().is_empty() && !eq_letters(name.trim(), &job.agent) && !name.trim().eq_ignore_ascii_case("@me")) {
        return Err(job.refusal("file a ticket under another name", &format!("Leave the reporter out: it is {}", job.agent)));
    }
    Ok(())
}

/// Whether the caller may do `what`, which needs `permission` or, with
/// `None`, nothing but a running job.
pub fn check_action(permission: Option<JobPermission>, what: &str) -> Result<(), String> {
    let Some(job) = limited()? else { return Ok(()) };
    match permission {
        Some(permission) if !job.may(permission) => Err(job.refusal(what, "Ask for it in a comment on your ticket")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(allow: &[JobPermission]) -> JobCaller {
        JobCaller {
            job: "job-1".into(),
            ticket: "TP-1".into(),
            tasks_dir: "/none/.tasks".into(),
            agent: "bot".into(),
            verified: true,
            ended: false,
            own_process: false,
            filed: None,
            limits: Some(JobLimits { tags: vec!["ready".into()], fields: vec!["engine".into()], allow: allow.iter().copied().collect() }),
        }
    }

    fn change(id: &str, edit: impl FnOnce(&mut Task)) -> Result<(), String> {
        let mut before = Task { title: "T".into(), assignee: Some("ann".into()), reporter: Some("ann".into()), ..Task::default() };
        before.comments.push(TaskComment::new("d".into(), Some("ann".into()), "hi".into()));
        before.relationships.depends_on.push("TP-9".into());
        let mut after = before.clone();
        edit(&mut after);
        check_change(Path::new("/none/.tasks"), id, &before, &after)
    }

    fn comment(author: &str) -> TaskComment {
        TaskComment::new("d".into(), Some(author.into()), "x".into())
    }

    #[test]
    fn a_job_changes_its_own_ticket_except_what_starts_work_or_names_a_person() {
        let _job = act_as_job(job(&[]));
        assert_eq!(change("TP-001", |task| task.description = Some("new".into())), Ok(()));
        assert_eq!(change("TP-1", |task| task.assignee = Some("eve".into())), Ok(()));
        assert_eq!(change("TP-1", |task| task.comments.push(comment("bot"))), Ok(()));
        for (edit, says) in [
            (Box::new(|task: &mut Task| task.assignee = Some("@fix".into())) as Box<dyn FnOnce(&mut Task)>, "assign the agent @fix"),
            (Box::new(|task| task.tags.push("Ready".into())), "set the tag Ready"),
            (Box::new(|task| task.reporter = Some("bot".into())), "who reported"),
            (Box::new(|task| task.comments.push(comment("ann"))), "under another name"),
            (Box::new(|task| task.comments[0].text = "bye".into()), "comment of someone else"),
            (Box::new(|task| task.comments.clear()), "comment of someone else"),
            (Box::new(|task| task.deleted_at = Some("now".into())), "delete"),
            (Box::new(|task| drop(task.custom_fields.insert("Engine".into(), crate::types::custom_value_string("x")))), "field engine"),
        ] {
            let refusal = change("TP-1", edit).expect_err(says);
            assert!(refusal.contains(says) && refusal.contains("job-1"), "{refusal}");
        }
    }

    #[test]
    fn a_job_only_comments_on_and_links_other_tickets() {
        let _job = act_as_job(job(&[]));
        assert_eq!(change("TP-2", |task| task.comments.push(comment("bot"))), Ok(()));
        assert_eq!(change("TP-2", |task| task.relationships.related.push("TP-1".into())), Ok(()));
        assert!(change("TP-2", |task| task.relationships.depends_on.clear()).is_err(), "removing a dependency can start work");
        assert!(change("TP-2", |task| task.title = "New".into()).is_err());
        assert!(check_status_and_assignee(Path::new("/none/.tasks"), "TP-2", &Task::default(), Some("Done"), None, &[]).is_err());
        assert!(check_status_and_assignee(Path::new("/none/.tasks"), "TP-1", &Task::default(), Some("Done"), None, &[]).is_ok());
        assert!(check_status_and_assignee(Path::new("/none/.tasks"), "TP-2", &Task::default(), None, None, &["assignee"]).is_err());
        assert!(check_status_and_assignee(Path::new("/none/.tasks"), "TP-1", &Task::default(), None, None, &["assignee"]).is_ok());
        assert!(check_status_and_assignee(Path::new("/none/.tasks"), "TP-1", &Task::default(), None, Some("@fix"), &[]).is_err());
    }

    /// Files TP-2, as the job that notes its tickets in `folder`.
    fn filer(folder: &Path) -> (JobCaller, Task) {
        let caller = JobCaller { filed: Some(folder.to_path_buf()), ..job(&[]) };
        let task = Task { title: "T".into(), created: "2027-01-01T00:00:00Z".into(), ..Task::default() };
        let _job = act_as_job(caller.clone());
        record_filed(Path::new("/none/.tasks"), "TP-2", &task);
        (caller, task)
    }

    /// Checks a new title for TP-2, which holds `before`, and with `write` notes it as written.
    fn retitle(before: &Task, title: &str, write: bool) -> Result<Task, String> {
        let after = Task { title: title.into(), ..before.clone() };
        check_change(Path::new("/none/.tasks"), "TP-2", before, &after)?;
        if write {
            written("TP-2");
        }
        Ok(after)
    }

    #[test]
    fn a_job_corrects_a_ticket_it_filed_until_someone_else_changes_it() {
        let dir = tempfile::tempdir().unwrap();
        let (caller, filed) = filer(&dir.path().join("job-1.filed"));
        let _job = act_as_job(caller);
        let mut now = retitle(&filed, "one", true).unwrap();
        // A comment, a link and an effort of others, with their history, change nothing.
        now.comments.push(comment("ann"));
        now.relationships.related.push("TP-9".into());
        let note = |field: &str| crate::types::TaskChangeLogEntry {
            extra: Default::default(),
            at: "2027-01-02T00:00:00Z".into(),
            actor: Some("ann".into()),
            changes: vec![crate::types::TaskChange { field: field.into(), old: None, new: None }],
        };
        now.effort = Some("3pt".into());
        now.history.extend([note("comment_added"), note("relationships"), note("effort")]);
        now = retitle(&now, "two", true).unwrap();
        assert_eq!(now.effort.as_deref(), Some("3pt"));
        // An effort hides no other change of the same history entry.
        let mut mixed = now.clone();
        let mut both = note("effort");
        both.changes.extend(note("priority").changes);
        mixed.history.push(both);
        assert!(retitle(&mixed, "mixed", false).is_err());
        // A change that was checked but not written leaves the former state.
        retitle(&now, "unwritten", false).unwrap();
        now = retitle(&now, "three", true).unwrap();
        // Changed and changed back: only the history tells.
        now.history.push(note("priority"));
        let refusal = retitle(&now, "four", true).err().unwrap();
        assert!(refusal.contains("may not change TP-2") && refusal.contains("someone else has changed it since"), "{refusal}");
    }

    #[test]
    fn a_filed_ticket_is_only_the_filing_jobs_and_until_a_job_starts_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("job-1.filed");
        let (caller, filed) = filer(&folder);
        let root = Path::new("/none/.tasks");
        for other in [None, Some(dir.path().join("job-2.filed"))] {
            let _job = act_as_job(JobCaller { filed: other, ..caller.clone() });
            assert!(retitle(&filed, "new", true).is_err_and(|refusal| refusal.contains(COMMENT_INSTEAD)));
        }
        let _job = act_as_job(caller);
        let status = |held: &[&str]| check_status_and_assignee(root, "TP-2", &filed, Some("Done"), None, held);
        assert_eq!(status(&[]), Ok(()));
        assert!(status(&["status"]).is_err_and(|refusal| refusal.contains(STARTED)), "a running job holds the change back");
        assert!(check_change(Path::new("/other/.tasks"), "TP-2", &filed, &Task { title: "new".into(), ..filed.clone() }).is_err());
        assert!(check_sprints(root, "TP-2").is_err());
        mark_started(&folder, root, "TP-3").unwrap();
        assert_eq!(status(&[]), Ok(()));
        mark_started(&folder, root, "tp-2").unwrap();
        assert!(status(&[]).is_err_and(|refusal| refusal.contains(STARTED)));
        assert!(retitle(&filed, "new", true).is_err_and(|refusal| refusal.contains(STARTED)));
    }

    #[test]
    fn a_held_change_keeps_the_guard_of_the_field_it_names() {
        let held = |allow: &[JobPermission], id: &str, fields: &[&str]| {
            let mut caller = job(allow);
            caller.limits.as_mut().unwrap().fields = vec![" Assignee ".into()];
            let _job = act_as_job(caller);
            check_status_and_assignee(Path::new("/none/.tasks"), id, &Task::default(), None, None, fields)
        };
        for id in ["TP-1", "TP-2"] {
            let refusal = held(&[JobPermission::Tickets], id, &["assignee", "status"]).expect_err(id);
            assert!(refusal.contains(&format!("the field assignee of {id}")), "{refusal}");
            assert_eq!(held(&[JobPermission::Tickets], id, &["status"]), Ok(()));
            assert_eq!(held(&[JobPermission::Tickets, JobPermission::Fields], id, &["assignee", "status"]), Ok(()));
        }
    }

    #[test]
    fn a_profile_with_a_permission_may_do_just_that() {
        let _job = act_as_job(job(&[JobPermission::Tickets, JobPermission::Agents]));
        assert_eq!(change("TP-2", |task| task.title = "New".into()), Ok(()));
        assert_eq!(change("TP-2", |task| task.assignee = Some("@fix".into())), Ok(()));
        assert!(change("TP-2", |task| task.tags.push("ready".into())).is_err());
        assert_eq!(check_action(Some(JobPermission::Agents), "start a job"), Ok(()));
        assert!(check_action(Some(JobPermission::Workspace), "change the config").is_err());
    }

    #[test]
    fn a_job_plans_its_own_ticket_and_others_only_with_a_permission() {
        let plan = |job: JobCaller, id| {
            let _job = act_as_job(job);
            check_sprints(Path::new("/none/.tasks"), id)
        };
        assert_eq!(plan(job(&[]), "TP-1"), Ok(()));
        assert!(plan(job(&[]), "TP-2").is_err_and(|refusal| refusal.contains("the sprints of TP-2")));
        assert!(plan(job(&[JobPermission::Fields]), "TP-2").is_err());
        assert_eq!(plan(job(&[JobPermission::Tickets]), "TP-2"), Ok(()));
        assert_eq!(plan(job(&[JobPermission::Workspace]), "TP-2"), Ok(()));
        assert!(plan(JobCaller { ended: true, ..job(&[]) }, "TP-1").is_err());
        let guarded = JobCaller { limits: Some(JobLimits { fields: vec!["Sprints".into()], ..JobLimits::default() }), ..job(&[]) };
        assert!(plan(guarded, "TP-1").is_err_and(|refusal| refusal.contains("field sprints")));
    }

    #[test]
    fn new_tickets_carry_the_agents_name_and_start_nothing() {
        let _job = act_as_job(job(&[]));
        let new = |assignee, reporter, tags: &[String], fields| check_new(&Requested { assignee, reporter, tags, fields });
        assert_eq!(new(Some("ann"), Some("bot"), &["x".into()], vec!["team"]), Ok(()));
        assert!(new(Some("@fix"), None, &[], vec![]).is_err());
        assert!(new(None, Some("ann"), &[], vec![]).is_err());
        assert!(new(None, None, &["ready".into()], vec![]).is_err());
        assert!(new(None, None, &[], vec!["engine"]).is_err());
    }

    #[test]
    fn a_guarded_type_goes_by_both_its_names() {
        for name in ["type", "Task_Type"] {
            let _job = act_as_job(JobCaller { limits: Some(JobLimits { fields: vec![name.into()], ..JobLimits::default() }), ..job(&[]) });
            assert!(guards_field("type") && guards_field("task_type") && !guards_field("priority"));
            assert!(change("TP-1", |task| task.task_type = "Bug".into()).is_err_and(|refusal| refusal.contains("change the field")), "{name}");
        }
        assert!(!guards_field("type"), "no job, no guard");
    }

    #[test]
    fn an_ended_job_writes_nothing_and_verifies_nobody() {
        let _job = act_as_job(JobCaller { ended: true, ..job(&[]) });
        assert!(change("TP-1", |task| task.description = Some("new".into())).is_err_and(|refusal| refusal.contains("is over")));
        assert!(check_action(None, "comment").is_err());
        assert!(!actor_verified(None));
        assert_eq!(agent_name(), None);
    }

    #[test]
    fn lotars_own_work_has_no_limits_and_no_verified_actor() {
        let _job = act_as_job(job(&[]));
        assert!(actor_verified(None));
        {
            let _own = own_work();
            assert_eq!(change("TP-2", |task| task.assignee = Some("@fix".into())), Ok(()));
            assert!(!actor_verified(None));
        }
        assert!(actor_verified(None));
        let _person = act_as_person();
        assert!(actor_verified(None));
        assert_eq!(change("TP-2", |task| task.title = "New".into()), Ok(()));
    }

    #[test]
    fn a_service_verifies_the_names_it_may_speak_for() {
        let _service = act_as_service(ServiceCaller { name: "desk".into(), users: vec!["Ann".into()] });
        assert!(actor_verified(Some("ann")));
        assert!(!actor_verified(Some("bot")));
        assert!(!actor_verified(Some("")));
        assert!(!actor_verified(None));
        assert!(!is_person());
        let _own = own_work();
        assert!(!actor_verified(Some("ann")));
    }

    #[test]
    fn a_service_verifies_a_name_in_any_letter_case_with_its_accents() {
        let _service = act_as_service(ServiceCaller { name: "desk".into(), users: vec!["änne".into()] });
        assert!(actor_verified(Some("Änne")));
        assert!(actor_verified(Some("ÄNNE")));
        assert!(!actor_verified(Some("anne")));
        assert!(!actor_verified(Some("Änne2")));
    }

    /// Rules match `Übung` with `übung`, so a job can't get past a guard by the spelling.
    #[test]
    fn limits_guard_a_tag_and_a_field_in_any_letter_case() {
        let limits = JobLimits { tags: vec!["übung".into()], fields: vec!["größe".into()], ..job(&[]).limits.unwrap() };
        let _job = act_as_job(JobCaller { limits: Some(limits), ..job(&[]) });
        assert!(change("TP-1", |task| task.tags.push("Übung".into())).is_err());
        assert!(change("TP-1", |task| task.tags.push("ubung".into())).is_ok());
        assert!(guards_field("GRÖßE"));
        assert!(change("TP-1", |task| drop(task.custom_fields.insert("GRÖßE".into(), serde_yaml_ng::Value::from(1)))).is_err());
    }

    #[test]
    fn without_limits_a_job_changes_what_it_did_before() {
        let _job = act_as_job(JobCaller { limits: None, ..job(&[]) });
        assert_eq!(change("TP-2", |task| task.assignee = Some("@fix".into())), Ok(()));
        assert_eq!(agent_name().as_deref(), Some("bot"));
    }

    /// A request's job writes with the variables of the server, which are not its choice.
    #[test]
    fn only_the_jobs_own_process_has_its_defaults_pinned() {
        let pinned = |own_process, allow: &[JobPermission]| {
            let _job = act_as_job(JobCaller { own_process, ..job(allow) });
            ["engine", "tags", "assignee", "priority"].map(pins_default)
        };
        assert_eq!(pinned(true, &[]), [true, true, true, false]);
        assert_eq!(pinned(true, &[JobPermission::Tags, JobPermission::Agents, JobPermission::Fields]), [false; 4]);
        assert_eq!(pinned(false, &[]), [false; 4]);
    }
}
