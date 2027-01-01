//! The T3 Code runner (DEV-1213), a crate of its own since DEV-1516: each
//! job's session is a T3 Code thread that runs on in T3 Code's server
//! without lotar. Its CLIs, titles, settings, busy or waiting threads, and
//! the [`RunnerBackend`] the job service calls; [`register`] hands it to the
//! job service.

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests may start processes directly; what lotar starts goes through utils::spawn (DEV-2319)"))]

// `crate::services` and the like resolve as they did inside lotar-agent.
use crate::config::AgentConfigExt;
use crate::errors::AgentResult;
use lotar_agent::services::agent_job_service::backend::*;
use lotar_agent::{api_types, automation, config, errors, services, storage, utils};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use thread_api::T3Cli;

#[cfg(feature = "machine")]
pub mod host;
#[cfg(feature = "machine")]
mod host_threads;
mod kept;
mod local;
mod resumed;
mod state;
pub mod thread_api;

pub use state::t3_thread_in;

/// Run `t3` jobs on this runner: an entry point calls it once at start,
/// beside `lotar_agent::install_hooks`.
pub fn register() {
    register_runner_backend(AgentRunnerKind::T3, &T3);
}

#[cfg(test)]
#[path = "../../lotar-core/tests/common/unit_test_environment.rs"]
mod test_environment;

// The unit tests save tasks through the task services, which reach
// automation only once the hooks are installed; jobs of runner `t3` reach
// this crate once it is registered.
#[cfg(test)]
#[ctor::ctor(unsafe)]
fn install_hooks_for_tests() {
    lotar_agent::install_hooks();
    register();
}

#[cfg(test)]
mod tests;

/// Write the profile's `tools.disallowed` and `env` into the Claude settings
/// of a new thread's worktree (DEV-618) before the thread starts: T3's CLI
/// takes no Claude settings, and T3's Claude sessions read the worktree's
/// `.claude/settings.local.json`. Only Claude threads read them: provider
/// `claudeAgent`, or none (the project's default model). The note for the
/// job log; a failure leaves the thread without them.
pub(crate) fn write_t3_claude_settings(
    providers: &crate::services::provider_registry::ProviderRegistry,
    worktree: &std::path::Path,
    profile: &AgentProfileDetail,
    provider: Option<&str>,
) -> Option<String> {
    if provider.is_some_and(|provider| !providers.reads_claude_settings(provider)) {
        return None;
    }
    let deny = profile.tools.as_ref().map(|tools| tools.disallowed.clone()).unwrap_or_default();
    let env = crate::services::agent_runner::expand_env_map(&profile.env).into_iter().collect();
    crate::services::claude_settings::write(worktree, &deny, &env)
}

/// Rename the thread a continued T3 job runs in to `title` before its turn
/// is sent (DEV-619); the job log's note says how it went. A rename that
/// fails leaves the thread's name and the job runs on.
pub(crate) fn rename_continued_t3_thread(
    launch: &SessionLaunch<'_>,
    table: &harnessmux::AgentTable,
    env: &[(String, String)],
    repo_root: Option<&std::path::Path>,
    title: &str,
) -> String {
    let thread = crate::services::agent_runner::registry().load(launch.name).ok().and_then(|record| record.agent_session);
    let program = table.get(launch.agent).map_err(|err| err.to_string()).and_then(|spec| block_on(spec.launch_command()).map_err(|err| err.to_string()));
    let renamed = match (thread, program) {
        (Some(thread), Ok((program, args))) => {
            let cli = T3Cli { program, args, env: env.to_vec(), cwd: repo_root.unwrap_or(launch.cwd).to_path_buf() };
            thread_api::rename_thread(&cli, &thread, title).map(|()| thread)
        }
        (None, _) => Err(format!("the session {} names no T3 Code thread", launch.name).into()),
        (_, Err(err)) => Err(err.into()),
    };
    match renamed {
        Ok(thread) => format!("Renamed the T3 Code thread {thread} to \"{title}\"."),
        Err(err) => format!("Could not rename the continued T3 Code thread to \"{title}\", so it keeps its name: {err}"),
    }
}

/// A T3 Code thread's title: the profile's or run's `thread_name` with the
/// ticket's templates filled in, else `<ID> <title>` (DEV-619). A name that
/// comes out empty falls back to the default too.
pub(crate) fn t3_thread_title(ticket_id: &str, task: Option<&crate::api_types::TaskDTO>, thread_name: Option<&str>) -> String {
    let named = thread_name.zip(task).map(|(template, task)| crate::automation::template::TemplateContext::from_task(task).expand(template).trim().to_string());
    match named.filter(|name| !name.is_empty()) {
        Some(name) => name,
        None => format!("{ticket_id} {}", task.map(|task| task.title.as_str()).unwrap_or_default()).trim().to_string(),
    }
}

/// A T3 Code thread runs on the T3 server and doesn't get the job's
/// environment (`LOTAR_TASKS_DIR`), so its lotar commands name the tasks
/// folder; in a worktree they would otherwise change the worktree's copy.
/// Threads of jobs before DEV-652 ran in worktrees T3 Code made, on
/// branches of their own (DEV-583), so the notes name those of the ticket
/// that hold uncommitted work. They stay there after a job carried them
/// over or dropped them, so the note leaves them to a job that takes the
/// work over; a merge job doesn't get it (DEV-608).
pub(crate) fn t3_thread_notes(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str, is_merge_job: bool, reporter: Option<&str>) -> String {
    let dir = fs::canonicalize(tasks_dir).unwrap_or_else(|_| tasks_dir.to_path_buf());
    let mut notes = format!(
        "- A T3 Code thread doesn't get LoTaR's environment: for this ticket and others in its repo, add `--tasks-dir \"{}\"` to the lotar command, \
so it changes the ticket in the main checkout, not a worktree copy. For a ticket in another repo, pass that repo's tasks folder instead.\n",
        dir.display()
    );
    // Nor the job's reporter (DEV-853): the agent sets it per command.
    match reporter {
        Some("") => {}
        Some(name) => notes.push_str(&format!(
            "- Put `{REPORTER_VAR}={}` in front of every lotar command, so your comments and tickets carry the agent's name, not the person's.\n",
            shell_word(name)
        )),
        None => notes.push_str(&format!(
            "- Put `{REPORTER_VAR}=<your agent name>` (`claude`, `codex`) in front of every lotar command, so your comments and tickets carry the agent's name, not the person's.\n"
        )),
    }
    if is_merge_job {
        return notes;
    }
    for (path, branch) in uncommitted_ticket_worktrees(tasks_dir, config, ticket_id) {
        let shown = path.display();
        notes.push_str(&format!(
            "- An earlier job on this ticket left uncommitted changes in `{shown}` (branch `{branch}`), outside your worktree. \
A job that takes the work over (a fix or rework) reads them there (`git -C \"{shown}\" status`, `git -C \"{shown}\" diff`) \
and carries over what it still needs; a later job may have carried them over or dropped them already, so check the ticket's \
commits and comments first. A review job leaves them alone. Leave that worktree as it is.\n"
        ));
    }
    notes
}

/// When the first saved job that ran a `t3` job's thread was created
/// (DEV-1274): the thread is the harnessmux `session`'s agent session. None
/// for a session without a thread, or a thread no ended job ran yet.
pub(crate) fn thread_first_job(tasks_dir: &std::path::Path, session: Option<&str>) -> Option<String> {
    let t3 = AgentRunnerKind::T3.as_str();
    let thread = crate::services::agent_runner::registry().load(session?).ok()?.agent_session?;
    saved_job_summaries(tasks_dir)
        .into_iter()
        .filter(|job| job.header.runner == t3 && job.status.as_ref().and_then(|status| status.agent_session.as_deref()) == Some(thread.as_str()))
        .filter_map(|job| crate::utils::time::parse_rfc3339(&job.header.created_at).ok().map(|at| (at, job.header.created_at.clone())))
        .min_by_key(|(at, _)| *at)
        .map(|(_, created_at)| created_at)
}

/// The worktrees of the T3 Code thread branches made from the ticket's
/// branch, or detached from it, that have uncommitted changes, with their
/// branches. The worktree that has the ticket's branch checked out is the
/// job's own.
pub(crate) fn uncommitted_ticket_worktrees(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str) -> Vec<(std::path::PathBuf, String)> {
    if !config.agent().agent_worktree.enabled {
        return Vec::new();
    }
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Vec::new();
    };
    let ticket_branch = build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
    let worktrees = agent_worktrees(&repo_root, &config.agent().agent_worktree.branch_prefix).unwrap_or_default();
    worktrees
        .into_iter()
        .filter(|worktree| worktree.ticket_branch == ticket_branch && (worktree.detached || worktree.branch != ticket_branch))
        .filter(|worktree| {
            let status = git_command(&worktree.path).args(["status", "--porcelain"]).output();
            status.is_ok_and(|status| status.status.success() && !status.stdout.is_empty())
        })
        .map(|worktree| (fs::canonicalize(&worktree.path).unwrap_or(worktree.path), worktree.branch))
        .collect()
}

/// `value` as one shell word: as it is when it needs no quotes, else in
/// single quotes.
pub(crate) fn shell_word(value: &str) -> String {
    if value.chars().all(|c| c.is_ascii_alphanumeric() || "._@+-".contains(c)) { value.to_string() } else { format!("'{}'", value.replace('\'', "'\\''")) }
}

/// The `thread` object of `t3 thread show <thread> --json`; `None` also
/// when T3 Code, here or on the thread's host, doesn't answer within
/// `CLI_TIMEOUT`: job start and end and the queue worker wait on it (DEV-1197).
pub(crate) fn t3_thread_show(cli: &T3Cli, thread: &str) -> Option<serde_json::Value> {
    crate::storage::safety::check_no_storage_lock("t3 thread show");
    let limit = crate::services::agent_env::t3_limit(local::CLI_TIMEOUT);
    // A host job's thread is shown on its host.
    #[cfg(feature = "machine")]
    if let Some(ssh) = host::thread_route(thread) {
        let shown = ssh.run_within(&format!("t3 thread show {} --json --messages 0", crate::services::agent_hosts::quote(thread)), limit).ok()?;
        let mut shown: serde_json::Value = serde_json::from_str(shown.trim()).ok()?;
        return shown.get_mut("thread").map(serde_json::Value::take);
    }
    let output = crate::utils::git::output_within(cli.command().args(["thread", "show", thread, "--json", "--messages", "0"]), limit)
        .ok()
        .filter(|output| output.status.success())?;
    let mut shown: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    shown.get_mut("thread").map(serde_json::Value::take)
}

/// T3's CLI as harnessmux's t3 agent runs it, with its arguments and
/// environment, in the tasks directory's repository.
pub(crate) fn t3_cli(tasks_dir: &std::path::Path) -> Option<T3Cli> {
    let local::LocalT3 { program, args, env } = local_t3()?;
    let cwd = resolve_repo_root(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf());
    Some(T3Cli { program, args, env, cwd })
}

/// T3's CLI as a `t3` job on the agent profile `agent` ran it: the profile's
/// `command`, `args` and `env` on top of the agent table's, as its session got
/// them, so a profile with its own T3 command or `T3CODE_HOME` reaches its own
/// T3 Code server (DEV-1021). The agent table's ([`t3_cli`]) for a job with no
/// profile, or one the ticket's project no longer configures.
pub(crate) fn job_t3_cli(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>) -> Option<T3Cli> {
    let profile = agent.and_then(|name| {
        #[cfg(test)]
        PROFILE_LOOKUPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
        crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?.agent().agent_profiles.get(name).cloned()
    });
    let Some(profile) = profile else {
        return t3_cli(tasks_dir);
    };
    let agent = AgentRunnerKind::T3.as_str();
    let table = crate::services::agent_runner::job_agent_table(agent, &profile).ok()?;
    let spec = table.get(agent).ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let session = crate::services::agent_runner::session_profile(&profile, HashMap::new()).ok()?;
    let env = spec.env.iter().chain(&session.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    let cwd = resolve_repo_root(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf());
    Some(T3Cli { program, args, env, cwd })
}

/// How often [`job_t3_cli`] resolved a project's config for a profile, for tests (DEV-1386).
#[cfg(test)]
pub(crate) static PROFILE_LOOKUPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The T3 CLIs that reach the T3 Code servers of the `(ticket, agent profile)`
/// jobs, each once, the agent table's first: profiles may name other servers.
/// Each project and profile is resolved once: the server's 30 s look passes
/// every ended job, and resolving the config per job was most of its idle CPU
/// (DEV-1386).
pub(crate) fn t3_clis<'a>(tasks_dir: &std::path::Path, jobs: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Vec<T3Cli> {
    let mut clis: Vec<T3Cli> = t3_cli(tasks_dir).into_iter().collect();
    let mut resolved: HashSet<(Option<String>, &str)> = HashSet::new();
    for (ticket_id, agent) in jobs {
        let Some(agent) = agent else {
            continue;
        };
        let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
        if !resolved.insert((project, agent)) {
            continue;
        }
        if let Some(cli) = job_t3_cli(tasks_dir, ticket_id, Some(agent))
            && !clis.contains(&cli)
        {
            clis.push(cli);
        }
    }
    clis
}

/// How long the answer for a ticket counts before T3 Code is asked again,
/// while the ticket's earlier threads stay the same: the queue tries a waiting
/// ticket every few hundred milliseconds, and each `t3` call takes about half
/// a second (DEV-599).
pub(crate) const T3_THREAD_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// Per ticket: when T3 Code was asked, about which earlier threads, and the
/// thread that holds the ticket, if any.
pub(crate) type T3ThreadAnswers = HashMap<String, (std::time::Instant, Vec<String>, Option<ThreadHold>)>;

pub(crate) static T3_THREAD_ANSWERS: LazyLock<Mutex<T3ThreadAnswers>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A T3 Code thread of an earlier job on the ticket that T3 Code still runs,
/// with that job's id (DEV-594). A thread can run on after its job ended:
/// T3 Code resumes a turn it paused for a usage limit, which the job counted
/// as failed, and the owner can answer in a thread. A second job would work
/// beside it, its own thread on a branch of its own, as T3 Code checks the
/// ticket's branch out in one worktree only.
///
/// A thread runs while its status is `running` or it has an `activeRunId`, as
/// harnessmux counts it. A thread that waits for an answer holds the ticket
/// too, so an answer given later can't start a turn beside the new job: the
/// owner decided so (DEV-600).
pub(crate) fn running_t3_thread(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<ThreadHold> {
    let mut threads: Vec<_> = saved_job_summaries(tasks_dir)
        .into_iter()
        .filter(|job| job.header.runner == AgentRunnerKind::T3.as_str() && crate::storage::identity::aliases_match(&job.header.ticket_id, ticket_id))
        .filter_map(|job| {
            let status = job.status.as_ref()?;
            Some((status.at.clone(), status.agent_session.clone()?, job.header.job_id.clone(), job.header.agent_profile.clone()))
        })
        .collect();
    if threads.is_empty() {
        return None;
    }
    threads.sort_by(|a, b| b.0.cmp(&a.0));
    let mut asked: Vec<String> = Vec::new();
    for (_, thread, _, _) in &threads {
        if !asked.contains(thread) {
            asked.push(thread.clone());
        }
    }
    if let Some((at, known, answer)) = T3_THREAD_ANSWERS.lock().ok()?.get(ticket_id)
        && at.elapsed() < T3_THREAD_RECHECK
        && *known == asked
    {
        return answer.clone();
    }
    // Unlocked while `t3` runs, so other tickets' starts don't wait for it.
    // Each thread on the T3 Code server its job's profile ran it on.
    let mut clis: HashMap<Option<String>, Option<T3Cli>> = HashMap::new();
    let answer = asked.iter().find_map(|thread| {
        let (_, _, job, agent) = threads.iter().find(|(_, known, _, _)| known == thread)?;
        let cli = clis.entry(agent.clone()).or_insert_with(|| job_t3_cli(tasks_dir, ticket_id, agent.as_deref())).as_ref()?;
        let shown = t3_thread_show(cli, thread)?;
        let job = job.clone();
        let waiting = t3_thread_waits(&shown);
        let link = shown.get("link").and_then(|link| link.as_str()).filter(|link| !link.is_empty()).map(str::to_string);
        t3_thread_busy(&shown).then(|| ThreadHold { thread: thread.clone(), job, link, waiting, until: jiff::Timestamp::now() + T3_THREAD_RECHECK })
    });
    T3_THREAD_ANSWERS.lock().ok()?.insert(ticket_id.to_string(), (std::time::Instant::now(), asked, answer.clone()));
    answer
}

/// This machine's `t3` CLI as harnessmux runs it: the agent table's program,
/// the arguments before its subcommand, and its env.
pub(crate) fn local_t3() -> Option<local::LocalT3> {
    let table = crate::services::agent_runner::agent_table().ok()?;
    let spec = table.get("t3").ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    Some(local::LocalT3 { program, args, env: spec.env.clone().into_iter().collect() })
}

/// Whether a thread `t3 thread show` describes runs or waits for an answer.
pub(crate) fn t3_thread_busy(shown: &serde_json::Value) -> bool {
    shown.get("status").and_then(|status| status.as_str()) == Some("running")
        || shown.get("activeRunId").is_some_and(|run| !run.is_null())
        || t3_thread_waits(shown)
}

pub(crate) fn t3_thread_waits(shown: &serde_json::Value) -> bool {
    shown.get("pendingRequestCount").and_then(serde_json::Value::as_u64).is_some_and(|count| count > 0)
}

/// The thread that held the ticket at its last start, as T3 Code answered
/// within [`T3_THREAD_RECHECK`]; asks T3 Code nothing.
fn recent_t3_thread_hold(ticket_id: &str) -> Option<ThreadHold> {
    let answers = T3_THREAD_ANSWERS.lock().ok()?;
    let (at, _, hold) = answers.get(ticket_id)?;
    hold.clone().filter(|_| at.elapsed() < T3_THREAD_RECHECK)
}

/// Stop the T3 Code run of a cancelled job's thread `thread` on the T3 Code
/// server its profile `agent` ran it on (DEV-1021), and log the outcome in the job.
pub(crate) fn stop_cancelled_thread(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, thread: &str) {
    let Some(cli) = job_t3_cli(tasks_dir, ticket_id, agent) else {
        return;
    };
    let note = match thread_api::stop_thread(&cli, thread, "lotar cancelled the thread's job") {
        Ok(()) => format!("Stopped the T3 Code thread {thread}: its job was cancelled."),
        Err(err) => format!("Could not stop the T3 Code thread {thread} of the cancelled job ({err}): stop it in T3 Code."),
    };
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(note.clone()));
    });
}

/// A completed t3 job settles its thread in T3 Code once its end rules ran
/// (owner 2026-11-17), also while the ticket waits for a person: the question
/// is on the ticket, the thread only a record (owner 2026-12-26, DEV-1909). A
/// settle that can't happen is a job note only (DEV-710).
pub(crate) fn settle_t3_thread(job_id: &str, config: &ResolvedConfig) {
    let job = JOB_REGISTRY.lock().ok().and_then(|registry| {
        registry.jobs.get(job_id).map(|state| (state.record.runner.clone(), state.record.agent_profile.clone(), state.record.session_id.clone()))
    });
    // Only a t3 job has a thread, and a job the registry no longer holds has no log to note in.
    let Some((_, agent, session)) = job.filter(|(runner, ..)| runner == AgentRunnerKind::T3.as_str()) else { return };
    let note = |message: String| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
    };
    let Some(session) = session else {
        note("The T3 Code thread was not settled: the job has no harnessmux session.".to_string());
        return;
    };
    let record = match crate::services::agent_runner::registry().load(&session) {
        Ok(record) => record,
        Err(err) => {
            note(format!("The T3 Code thread was not settled: session {session} can't be read: {err}"));
            return;
        }
    };
    note(match settle_session(&record, agent.as_deref(), config, crate::services::agent_env::t3_limit(SETTLE_TIMEOUT)) {
        Ok(link) => format!("Settled the T3 Code thread {link}"),
        Err(err) => format!("The T3 Code thread was not settled: {err}"),
    });
}

/// Settle the T3 Code thread of the harnessmux session `record`, run by the
/// agent profile `agent`: its link, or why T3 Code refused or did not answer
/// within `limit`.
pub(crate) fn settle_session(record: &harnessmux::SessionRecord, agent: Option<&str>, config: &ResolvedConfig, limit: Duration) -> AgentResult<String> {
    let table = match agent.and_then(|name| config.agent().agent_profiles.get(name)) {
        Some(profile) => crate::services::agent_runner::job_agent_table(&record.agent, profile),
        None => crate::services::agent_runner::agent_table(),
    };
    let table = table?;
    let spec = table.get(&record.agent).map_err(|err| err.to_string())?;
    // harnessmux's `t3 thread show` and MCP calls have no time limit, and a job's end work waits on them: a candidate
    // for the wait DEV-969 found, though the unsymbolized sample doesn't prove it (DEV-984).
    let settled = crate::services::agent_runner::block_on_within(limit, harnessmux::backend::t3::settle(spec, record));
    settled.ok_or_else(|| format!("T3 Code did not answer within {}", crate::services::text::duration_text(limit)))?.map_err(|err| err.to_string().into())
}

/// How long settling one T3 Code thread may take.
pub(crate) const SETTLE_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// Pass the resolved option through harnessmux's native options because its generic T3 effort always uses `effort`.
pub(crate) fn resolve_t3_effort(
    launch: &SessionLaunch<'_>,
    tasks_dir: &std::path::Path,
    table: &harnessmux::AgentTable,
    profile: &mut harnessmux::Profile,
) -> Option<String> {
    let effort = profile.effort.take()?;
    let (Some(provider), Some(model)) = (&profile.provider, &profile.model) else {
        return Some(format!("T3 Code will use the project's default model and effort; skipping requested effort {effort} without a provider and model."));
    };
    let option = (|| {
        let spec = table.get(launch.agent).map_err(|err| err.to_string())?;
        let (program, args) = block_on(spec.launch_command()).map_err(|err| err.to_string())?;
        let env = spec.env.iter().chain(&profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
        let cli = T3Cli { program, args, env, cwd: launch.cwd.to_path_buf() };
        thread_api::effort_option(
            &cli,
            #[cfg(feature = "machine")]
            launch.hosted.map(|hosted| &hosted.ssh),
            provider,
            model,
        )
    })();
    match option {
        Ok(Some(id)) => {
            profile.options.insert(id, effort.to_string());
            None
        }
        Ok(None) => Some(format!("T3 Code's {provider} model {model} has no reasoning effort option; skipping requested effort {effort}.")),
        Err(err) => {
            // Without the catalog, harnessmux's generic `effort` is right for Claude only: T3 Code refuses a launch with
            // an option the model doesn't have (DEV-2233).
            let claude = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir)).t3_agent(provider) == "claude";
            let instead = if claude { format!("passing effort {effort} as `effort`") } else { format!("skipping requested effort {effort}") };
            let note = format!("Could not look up T3 Code's reasoning effort option for {provider}/{model}; {instead}: {err}");
            if claude {
                profile.effort = Some(effort);
            }
            Some(note)
        }
    }
}

/// Settle the T3 Code thread whose turn T3 Code paused at a usage limit, so
/// it doesn't resume the turn at the reset. Whether it is settled. It goes
/// to the T3 Code the session ran on: a profile's own `T3CODE_HOME` or
/// command names another server than the global agent table.
pub(crate) fn settle_paused_thread(
    tasks_dir: &std::path::Path,
    record: &harnessmux::registry::SessionRecord,
    profile: &AgentProfileDetail,
    thread: &str,
) -> bool {
    session_t3_cli(record, profile).or_else(|| t3_cli(tasks_dir)).is_some_and(|cli| thread_api::settle_thread(&cli, thread).is_ok())
}

/// T3's CLI as harnessmux's t3 backend ran it for the session: the job's
/// agent command with its arguments (a profile's `command` and `args` win),
/// the agent table's env with the session's on top, in the session's
/// directory.
pub(crate) fn session_t3_cli(record: &harnessmux::registry::SessionRecord, profile: &AgentProfileDetail) -> Option<T3Cli> {
    let table = crate::services::agent_runner::job_agent_table(&record.agent, profile).ok()?;
    let spec = table.get(&record.agent).ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let env = spec.env.iter().chain(&record.profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    Some(T3Cli { program, args, env, cwd: record.cwd.clone() })
}

/// T3 Code's default provider and model for a T3 job that names none,
/// while a usage hold, `agent.provider_gate.max_parallel_jobs` or
/// `avoid_author` (`gate_limited`, DEV-987, DEV-1368) needs the provider it
/// would run on.
pub(crate) fn t3_default_for_holds(
    tasks_dir: &std::path::Path,
    profile: &AgentProfileDetail,
    pauses: &[QueuePause],
    gate_limited: bool,
) -> Option<ModelSelection> {
    if profile.runner.parse::<AgentRunnerKind>() != Ok(AgentRunnerKind::T3)
        || profile.provider.is_some()
        || !(gate_limited || pauses.iter().any(|pause| pause.reason == PauseReason::Usage))
    {
        return None;
    }
    let table = crate::services::agent_runner::job_agent_table("t3", profile).ok()?;
    let spec = table.get("t3").ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let env = spec.env.iter().chain(&profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    let project = crate::services::agent_runner::session_project(tasks_dir);
    let cli = T3Cli { program, args, env, cwd: project.clone() };
    thread_api::project_default(&cli, &project).ok()
}

/// The T3 Code runner's [`RunnerBackend`].
pub(crate) struct T3;

impl RunnerBackend for T3 {
    /// harnessmux starts the thread of a t3 session in a worktree there
    /// (`t3_thread_launch`, DEV-657); T3 Code makes no worktree of its own.
    /// The thread gets the ticket's title, and a new one the profile's Claude
    /// settings (DEV-618).
    fn prepare_launch(
        &self,
        launch: &SessionLaunch<'_>,
        tasks_dir: &std::path::Path,
        ticket_id: &str,
        profile: &AgentProfileDetail,
        session: &mut harnessmux::Profile,
    ) -> AgentResult<Launch> {
        // A continued t3 session without a thread launches one (DEV-966).
        let new_thread = !launch.resume
            || crate::services::agent_runner::registry()
                .load(launch.name)
                .is_ok_and(|record| crate::services::agent_runner::t3_session_without_thread(&record));
        let task = Storage::try_open(tasks_dir).and_then(|storage| TaskService::get(&storage, ticket_id, None).ok());
        let title = t3_thread_title(ticket_id, task.as_ref(), profile.thread_name.as_deref());
        let rename_to = (!new_thread && profile.thread_name.is_some()).then(|| title.clone());
        session.title = Some(title);
        let mut notes = Vec::new();
        // A new thread's Claude settings (DEV-618), in the worktree lotar made.
        if new_thread && !launch.on_host() && worktree_context_at(tasks_dir, launch.cwd).worktree_path.is_some() {
            let providers = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir));
            notes.extend(write_t3_claude_settings(&providers, launch.cwd, profile, session.provider.as_deref()));
        }
        Ok(Launch { new_thread, rename_to, notes })
    }

    fn launch_options(
        &self,
        launch: &SessionLaunch<'_>,
        tasks_dir: &std::path::Path,
        prepared: &Launch,
        table: &harnessmux::AgentTable,
        session: &mut harnessmux::Profile,
    ) -> Option<String> {
        if prepared.new_thread { resolve_t3_effort(launch, tasks_dir, table, session) } else { None }
    }

    fn before_turn(
        &self,
        launch: &SessionLaunch<'_>,
        tasks_dir: &std::path::Path,
        prepared: &Launch,
        table: &harnessmux::AgentTable,
        env: &[(String, String)],
    ) -> Option<String> {
        let title = prepared.rename_to.as_deref()?;
        Some(rename_continued_t3_thread(launch, table, env, resolve_repo_root(tasks_dir).as_deref(), title))
    }

    fn beside_turn(&self, launch: &SessionLaunch<'_>, tasks_dir: &std::path::Path, ticket_id: &str) -> Vec<String> {
        let own = crate::services::agent_runner::registry().load(launch.name).ok().and_then(|record| record.agent_session);
        kept::settle_superseded(tasks_dir, ticket_id, own.as_deref())
    }

    fn runs_on(&self) -> bool {
        true
    }

    /// harnessmux's words when T3 Code's server isn't started, when nothing
    /// answers at the address it left behind, and when it stopped answering
    /// during a turn.
    fn server_down(&self, error: &str) -> bool {
        let error = error.to_lowercase();
        ["t3 code server doesn't run", "could not reach the t3 code server", "t3 code server didn't answer for"].iter().any(|text| error.contains(text))
    }

    fn thread_undecided(&self, error: &str) -> bool {
        error.contains("can't tell whether that turn made a thread")
    }

    fn keeps_provider(&self) -> bool {
        true
    }

    /// A t3 session of a job before DEV-652 ran in the main checkout, its
    /// thread in a worktree T3 Code made; the job then starts a new thread in
    /// lotar's worktree, with a handoff from that one.
    fn refuse_continue(
        &self,
        tasks_dir: &std::path::Path,
        config: &ResolvedConfig,
        record: &harnessmux::registry::SessionRecord,
    ) -> Option<(String, &'static str)> {
        (config.agent().agent_worktree.enabled && worktree_context_at(tasks_dir, &record.cwd).worktree_path.is_none()).then(|| {
            (
                format!(
                    "The session {}'s T3 Code thread runs in a worktree T3 Code made; this job starts a new thread in the ticket's worktree, with a handoff.",
                    record.name
                ),
                "its T3 Code thread runs in a worktree T3 Code made",
            )
        })
    }

    /// T3 launches store the resolved option in harnessmux and the requested
    /// effort in the job log: the thread's first job's.
    fn continued_effort(&self, tasks_dir: &std::path::Path, job_id: &str, record: &harnessmux::registry::SessionRecord) -> Option<String> {
        let thread = record.agent_session.as_deref()?;
        saved_job_summaries(tasks_dir)
            .into_iter()
            .filter(|job| job.header.job_id != job_id && job.status.as_ref().and_then(|status| status.agent_session.as_deref()) == Some(thread))
            .min_by(|a, b| a.header.created_at.cmp(&b.header.created_at))
            .and_then(|job| job.header.effort.clone())
    }

    /// Its provider's agent (`claudeAgent` is `claude`), so `comment.author`
    /// conditions on `claude` or `codex` match; none without a provider.
    fn reporter(
        &self,
        _kind: AgentRunnerKind,
        providers: &crate::services::provider_registry::ProviderRegistry,
        profile: &AgentProfileDetail,
    ) -> Option<String> {
        profile.provider.as_deref().map(|provider| providers.t3_agent(provider)).filter(|name| !name.is_empty())
    }

    fn prompt_notes(&self, tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str, is_merge_job: bool, reporter: Option<&str>) -> String {
        t3_thread_notes(tasks_dir, config, ticket_id, is_merge_job, reporter)
    }

    fn handoff_note(&self, thread: &str) -> Option<String> {
        Some(format!("- Its T3 Code thread: {thread}\n"))
    }

    fn asks_result(&self) -> bool {
        true
    }

    fn takes_usage_fallback(&self) -> bool {
        true
    }

    fn thread_since(&self, tasks_dir: &std::path::Path, session: Option<&str>) -> Option<String> {
        thread_first_job(tasks_dir, session)
    }

    fn default_model(&self, tasks_dir: &std::path::Path, profile: &AgentProfileDetail, pauses: &[QueuePause], gate_limited: bool) -> Option<ModelSelection> {
        t3_default_for_holds(tasks_dir, profile, pauses, gate_limited)
    }

    fn end_steps(&self) -> (&'static str, &'static str) {
        ("settling its T3 Code thread", "settling kept T3 Code threads")
    }

    fn settle(&self, job_id: &str, config: &ResolvedConfig) {
        settle_t3_thread(job_id, config);
    }

    fn stop_cancelled(&self, job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, thread: &str) {
        stop_cancelled_thread(job_id, tasks_dir, ticket_id, agent, thread);
    }

    fn paused_thread(&self, session: Option<&str>) -> Option<(harnessmux::registry::SessionRecord, String)> {
        let record = crate::services::agent_runner::registry().load(session?).ok()?;
        let thread = record.agent_session.clone()?;
        Some((record, thread))
    }

    fn settle_paused(&self, tasks_dir: &std::path::Path, record: &harnessmux::registry::SessionRecord, profile: &AgentProfileDetail, thread: &str) -> bool {
        settle_paused_thread(tasks_dir, record, profile, thread)
    }

    fn provider_instance(&self, providers: &crate::services::provider_registry::ProviderRegistry, provider: String) -> String {
        providers.t3_instance(provider)
    }

    fn woken_by_task(&self, tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, thread: &str, run: &str) -> Option<bool> {
        let cli = job_t3_cli(tasks_dir, ticket_id, agent)?;
        thread_api::woken_by_task(&cli, thread, run).ok()
    }

    fn thread_busy(&self, tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, thread: &str) -> bool {
        job_t3_cli(tasks_dir, ticket_id, agent).and_then(|cli| t3_thread_show(&cli, thread)).is_some_and(|shown| t3_thread_busy(&shown))
    }

    #[cfg(feature = "machine")]
    fn stop_host_thread(&self, thread: &str, why: &str) -> AgentResult<()> {
        thread_api::stop_thread(&T3Cli::routed(), thread, why)
    }

    #[cfg(feature = "machine")]
    /// This machine's T3 Code, whose version the host's must match (DEV-901).
    fn host_check(&self) -> Option<AgentResult<crate::services::agent_hosts::Check>> {
        Some(
            local_t3()
                .map(|local| crate::services::agent_hosts::Check::Thread(std::sync::Arc::new(local)))
                .ok_or_else(|| "no t3 CLI on this machine to compare versions with".into()),
        )
    }

    #[cfg(feature = "machine")]
    fn route_thread(&self, thread: &str, ssh: &crate::services::agent_hosts::Ssh) {
        host::route_thread(thread, ssh);
    }

    #[cfg(feature = "machine")]
    fn route_saved(&self, tasks_dir: &std::path::Path, jobs: &[std::sync::Arc<crate::services::agent_log_service::SavedJob>]) {
        host::route_saved(tasks_dir, jobs);
    }

    fn thread_hold(&self, tasks_dir: &std::path::Path, ticket_id: &str) -> Option<ThreadHold> {
        running_t3_thread(tasks_dir, ticket_id)
    }

    fn recent_hold(&self, ticket_id: &str) -> Option<ThreadHold> {
        recent_t3_thread_hold(ticket_id)
    }

    fn look(&self, tasks_dir: &std::path::Path) {
        resumed::look(tasks_dir);
    }

    fn settle_kept(&self, tasks_dir: &std::path::Path) {
        kept::settle_now(tasks_dir);
    }
}
