//! T3 Code threads: CLIs, titles, settings and busy or waiting threads.

use super::*;

/// What a thread on an agent host reads (DEV-901): the tickets stay on the
/// Mac, so it changes them through lotar's MCP tools; the host has no
/// secrets.
pub(super) fn host_note(host: &str, lotar_mcp: bool) -> String {
    let tickets = if lotar_mcp {
        "Read and change tickets only through the lotar MCP tools: the tickets live on the Mac, and the lotar CLI there sees none."
    } else {
        "The tickets live on the Mac, and the lotar CLI there sees none: report what you would change on the ticket in your last message."
    };
    format!(
        "\nAgent host:\nThis thread runs on {host}, a second machine, in a worktree at the same path as on the Mac; lotar brings your commits back. {tickets} \
{host} holds no secrets, credentials or opgate: when the work needs one, stop and say so in your last message. \
Checks you run there take {host}'s own check lock, not the Mac's: through the repository's scripts that take it, or `lotar agent check-lock -- <check>` \
with the lotar on {host}'s PATH.\n"
    )
}

/// Write the profile's `tools.disallowed` and `env` into the Claude settings
/// of a new thread's worktree (DEV-618) before the thread starts: T3's CLI
/// takes no Claude settings, and T3's Claude sessions read the worktree's
/// `.claude/settings.local.json`. Only Claude threads read them: provider
/// `claudeAgent`, or none (the project's default model). The note for the
/// job log; a failure leaves the thread without them.
pub(super) fn write_t3_claude_settings(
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
    crate::services::t3_claude_settings::write(worktree, &deny, &env)
}

/// Rename the thread a continued T3 job runs in to `title` before its turn
/// is sent (DEV-619); the job log's note says how it went. A rename that
/// fails leaves the thread's name and the job runs on.
pub(super) fn rename_continued_t3_thread(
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
            crate::services::t3_thread_api::rename_thread(&cli, &thread, title).map(|()| thread)
        }
        (None, _) => Err(format!("the session {} names no T3 Code thread", launch.name)),
        (_, Err(err)) => Err(err),
    };
    match renamed {
        Ok(thread) => format!("Renamed the T3 Code thread {thread} to \"{title}\"."),
        Err(err) => format!("Could not rename the continued T3 Code thread to \"{title}\", so it keeps its name: {err}"),
    }
}

/// A T3 Code thread's title: the profile's or run's `thread_name` with the
/// ticket's templates filled in, else `<ID> <title>` (DEV-619). A name that
/// comes out empty falls back to the default too.
pub(super) fn t3_thread_title(ticket_id: &str, task: Option<&crate::api_types::TaskDTO>, thread_name: Option<&str>) -> String {
    let named = thread_name.zip(task).map(|(template, task)| crate::automation::template::TemplateContext::from_task(task).expand(template).trim().to_string());
    match named.filter(|name| !name.is_empty()) {
        Some(name) => name,
        None => format!("{ticket_id} {}", task.map(|task| task.title.as_str()).unwrap_or_default()).trim().to_string(),
    }
}

/// The `thread` object of `t3 thread show <thread> --json`; `None` also
/// when T3 Code, here or on the thread's host, doesn't answer within
/// `CLI_TIMEOUT`: job start and end and the queue worker wait on it (DEV-1197).
pub(super) fn t3_thread_show(cli: &T3Cli, thread: &str) -> Option<serde_json::Value> {
    crate::storage::safety::check_no_storage_lock("t3 thread show");
    let limit = crate::services::t3_thread_api::t3_limit(crate::services::t3_thread_api::CLI_TIMEOUT);
    if let Some(ssh) = crate::services::agent_hosts::thread_route(thread) {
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
pub(super) fn t3_cli(tasks_dir: &std::path::Path) -> Option<T3Cli> {
    let crate::services::agent_hosts::LocalT3 { program, args, env } = local_t3()?;
    let cwd = resolve_repo_root(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf());
    Some(T3Cli { program, args, env, cwd })
}

/// T3's CLI as a `t3` job on the agent profile `agent` ran it: the profile's
/// `command`, `args` and `env` on top of the agent table's, as its session got
/// them, so a profile with its own T3 command or `T3CODE_HOME` reaches its own
/// T3 Code server (DEV-1021). The agent table's ([`t3_cli`]) for a job with no
/// profile, or one the ticket's project no longer configures.
pub(super) fn job_t3_cli(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>) -> Option<T3Cli> {
    let profile = agent.and_then(|name| {
        #[cfg(test)]
        PROFILE_LOOKUPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
        crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?.agent_profiles.get(name).cloned()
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
pub(super) static PROFILE_LOOKUPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The T3 CLIs that reach the T3 Code servers of the `(ticket, agent profile)`
/// jobs, each once, the agent table's first: profiles may name other servers.
/// Each project and profile is resolved once: the server's 30 s look passes
/// every ended job, and resolving the config per job was most of its idle CPU
/// (DEV-1386).
pub(super) fn t3_clis<'a>(tasks_dir: &std::path::Path, jobs: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Vec<T3Cli> {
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
pub(super) const T3_THREAD_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// A T3 Code thread of an earlier job that holds later jobs on its ticket.
#[derive(Debug, Clone)]
pub(crate) struct T3ThreadHold {
    pub thread: String,
    pub job: String,
    /// The thread's link in T3 Code, when `t3 thread show` names one.
    pub link: Option<String>,
    /// The thread waits for an answer rather than runs a turn (DEV-600).
    pub waiting: bool,
}

impl T3ThreadHold {
    pub(super) fn describe(&self) -> String {
        let what = if self.waiting { "waits for an answer" } else { "still runs" };
        format!("the T3 Code thread {} of the job {} {what}", self.thread, self.job)
    }
}

/// Per ticket: when T3 Code was asked, about which earlier threads, and the
/// thread that holds the ticket, if any.
pub(super) type T3ThreadAnswers = HashMap<String, (std::time::Instant, Vec<String>, Option<T3ThreadHold>)>;

pub(super) static T3_THREAD_ANSWERS: LazyLock<Mutex<T3ThreadAnswers>> = LazyLock::new(|| Mutex::new(HashMap::new()));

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
pub(super) fn running_t3_thread(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<T3ThreadHold> {
    let mut threads: Vec<_> = saved_job_summaries(tasks_dir)
        .into_iter()
        .filter(|job| job.header.runner == AgentRunnerKind::T3.as_str() && crate::storage::identity::aliases_match(&job.header.ticket_id, ticket_id))
        .filter_map(|job| job.status.and_then(|status| Some((status.at, status.agent_session?, job.header.job_id, job.header.agent_profile))))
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
        t3_thread_busy(&shown).then(|| T3ThreadHold { thread: thread.clone(), job, link, waiting })
    });
    T3_THREAD_ANSWERS.lock().ok()?.insert(ticket_id.to_string(), (std::time::Instant::now(), asked, answer.clone()));
    answer
}

/// This Mac's `t3` CLI as harnessmux runs it: the agent table's program,
/// the arguments before its subcommand, and its env.
pub(super) fn local_t3() -> Option<crate::services::agent_hosts::LocalT3> {
    let table = crate::services::agent_runner::agent_table().ok()?;
    let spec = table.get("t3").ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    Some(crate::services::agent_hosts::LocalT3 { program, args, env: spec.env.clone().into_iter().collect() })
}

/// Whether a thread `t3 thread show` describes runs or waits for an answer.
pub(super) fn t3_thread_busy(shown: &serde_json::Value) -> bool {
    shown.get("status").and_then(|status| status.as_str()) == Some("running")
        || shown.get("activeRunId").is_some_and(|run| !run.is_null())
        || t3_thread_waits(shown)
}

pub(super) fn t3_thread_waits(shown: &serde_json::Value) -> bool {
    shown.get("pendingRequestCount").and_then(serde_json::Value::as_u64).is_some_and(|count| count > 0)
}

/// The thread that held the ticket at its last start, as T3 Code answered
/// within [`T3_THREAD_RECHECK`]; asks T3 Code nothing.
pub(crate) fn recent_t3_thread_hold(ticket_id: &str) -> Option<T3ThreadHold> {
    let answers = T3_THREAD_ANSWERS.lock().ok()?;
    let (at, _, hold) = answers.get(ticket_id)?;
    hold.clone().filter(|_| at.elapsed() < T3_THREAD_RECHECK)
}
