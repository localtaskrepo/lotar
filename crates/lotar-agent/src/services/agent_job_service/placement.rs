//! Placing jobs on agent hosts and this machine's slots, and waiting on hosts.

use super::*;
use crate::config::AgentConfigExt;
use crate::services::launch_gate::JobKind;

/// The end of a session run on a host: cut off by its hours (DEV-998), the
/// job waits for them and resumes its session there to its end (`None`);
/// else its end once its commits came back.
pub(super) fn end_on_host(
    run: &JobRun,
    hosted: hosted::Hosted,
    end: RunEnd,
    watch: Option<crate::services::agent_hosts::HostWatch>,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> Option<RunEnd> {
    let Some((agent, host_name)) = run.agent.zip(cut_off_by_hours(run.job_id, &hosted, &end, watch.as_ref())) else {
        // Not cut off: a loss the watch marked doesn't outlive the job.
        crate::services::agent_hosts::clear_cut_off(run.job_id);
        return Some(finish_on_host(run.job_id, run.ticket_id, hosted, end, run.name));
    };
    drop((hosted, watch));
    let _ = AgentContextService::append_messages(run.tasks_dir, run.config, run.ticket_id, std::mem::take(context_messages), None);
    let why = format!("{host_name} went away after its hours ended");
    resume_session_to_end(run.job_id, run.runner_kind, agent, run.name, run.profile, run.tasks_dir, run.ticket_id, run.config, &why, Some(&host_name));
    None
}

/// Frees the job's slot on its host, and drops its cut-off mark, when dropped.
pub(super) struct HostSlot<'a>(pub(super) &'a str);

impl Drop for HostSlot<'_> {
    fn drop(&mut self) {
        crate::services::agent_hosts::release(self.0);
        crate::services::agent_hosts::clear_cut_off(self.0);
    }
}

/// Watch the job's host for a loss in the hour after its hours (DEV-998),
/// with a note in the job when it sees one. The loss marks the job cut off
/// at once: a restart of lotar before its runner reports it (T3 Code waits
/// up to an hour) still takes it over as one.
pub(super) fn watch_host(job_id: &str, hosted: &hosted::Hosted) -> Option<crate::services::agent_hosts::HostWatch> {
    let (job_id, name, host) = (job_id.to_string(), hosted.name.clone(), hosted.host.clone());
    crate::services::agent_hosts::HostWatch::start(&hosted.host, move |at| {
        if let Some(opens) = crate::services::agent_hosts::hours_just_ended(&host, at) {
            crate::services::agent_hosts::mark_cut_off(&job_id, opens);
        }
        let note = format!("{name} doesn't answer since {}, after its hours ended.", crate::services::agent_hosts::host_clock(&host, at));
        update_job(&job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    })
}

/// A host job cut off at the end of its host's hours (DEV-998): the run
/// didn't end well and the host went away within an hour after its hours
/// ended, as one that powers off then: the `watch` saw it go, also when it
/// answers again by now, or it doesn't answer now. The job doesn't fail:
/// its worktree stays there and it resumes when the hours start again
/// ([`wait_for_host_hours`]), not before. The host's name, after a note
/// in the job.
pub(super) fn cut_off_by_hours(job_id: &str, hosted: &hosted::Hosted, end: &RunEnd, watch: Option<&crate::services::agent_hosts::HostWatch>) -> Option<String> {
    if should_stop_job(job_id) || matches!(end, RunEnd::Stopped | RunEnd::WaitingForAnswer(_) | RunEnd::Exited(Some(0))) {
        return None;
    }
    let watched = watch.and_then(crate::services::agent_hosts::HostWatch::lost_at);
    let opens = crate::services::agent_hosts::hours_just_ended(&hosted.host, watched.unwrap_or_else(crate::services::agent_hosts::now))?;
    if watched.is_none() && hosted.ssh.run("true").is_ok() {
        return None;
    }
    let note = format!(
        "Paused, not failed: {} went away after its hours ended. Its worktree stays there; the job resumes there after {}.",
        hosted.name,
        crate::services::agent_hosts::host_clock(&hosted.host, opens)
    );
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(note.clone()));
    });
    crate::services::agent_hosts::mark_cut_off(job_id, opens);
    Some(hosted.name.clone())
}

/// How often a job that waits for its host's hours looks again.
pub(super) const HOST_WAIT_STEP: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(5) };

/// Wait until the job's host answers (DEV-998): outside its hours until
/// they start, then wake it until it answers, at most an hour. A job the
/// host cut off waits for those hours also when it answers before. The
/// job keeps its slot there meanwhile. `false` when it was cancelled.
pub(super) fn wait_for_host_hours(job_id: &str, tasks_dir: &std::path::Path, name: &str, host: &crate::config::types::AgentHostConfig) -> bool {
    use crate::services::agent_hosts::{HostWait, host_clock, host_wait, wake};
    crate::services::agent_hosts::assign_resumed(job_id, name);
    let ssh = crate::services::agent_hosts::Ssh::new(&host.ssh);
    let progress = |note: String| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    };
    let (mut until, mut opened, cut_off) = (None, None, crate::services::agent_hosts::cut_off_until(job_id));
    loop {
        let now = crate::services::agent_hosts::now();
        // Asleep until the hours start: no ssh meanwhile.
        let step = match until {
            Some(until) if now < until => None,
            _ => Some(host_wait(host, now, ssh.run("true").is_ok(), opened, cut_off)),
        };
        // A host that answers takes the job, also a cancelled one: its commits come back.
        if step == Some(HostWait::Resume) {
            return true;
        }
        if wait_cancelled(job_id, tasks_dir) {
            crate::services::agent_hosts::release(job_id);
            return false;
        }
        if let Some(HostWait::Until(opens)) = step {
            progress(format!("Waits for {name}'s hours: resumes there after {}.", host_clock(host, opens)));
            until = Some(opens);
        }
        if step == Some(HostWait::Wake) {
            if opened.is_none() {
                opened = Some(now);
                progress(format!("{name}'s hours started; waits for it to answer."));
            }
            if wake(name, host, now) {
                progress(format!("Woke {name} at {}.", host_clock(host, now)));
            }
            std::thread::sleep(HOST_WAIT_STEP * 6);
        } else {
            std::thread::sleep(HOST_WAIT_STEP);
        }
    }
}

/// The job's agent table with `agent` run over ssh on its host (DEV-911),
/// with the profile's env but not this machine's PATH and lotar paths.
pub(super) fn host_agent_table(
    hosted: &hosted::Hosted,
    table: harnessmux::AgentTable,
    agent: &str,
    profile: &AgentProfileDetail,
) -> Result<harnessmux::AgentTable, String> {
    let env = crate::services::agent_runner::expand_env_map(&profile.env).into_iter().collect();
    hosted.agent_table(table, agent, &env)
}

/// What a host's thread gets of the profile (DEV-901): its deny rules and env.
pub(super) fn host_thread_settings(profile: &AgentProfileDetail) -> hosted::ThreadSettings {
    hosted::ThreadSettings {
        deny: profile.tools.as_ref().map(|tools| tools.disallowed.clone()).unwrap_or_default(),
        env: crate::services::agent_runner::expand_env_map(&profile.env).into_iter().collect(),
    }
}

/// The lotar MCP server a host's thread reaches on this machine: the job's env,
/// so it knows the job, and the job server's tools.
pub(super) fn host_mcp_server(tasks_dir: &std::path::Path, env: &HashMap<String, String>, on_lost: Box<dyn Fn(&str) + Send>) -> hosted::McpServer {
    let program = current_lotar_binary().unwrap_or_else(|| std::path::PathBuf::from("lotar"));
    let mut server_env: std::collections::BTreeMap<String, String> = env.iter().map(|(key, value)| (key.clone(), value.clone())).collect();
    if let harnessmux::McpServer::Stdio { env, .. } = crate::services::agent_runner::lotar_mcp_server(&program.to_string_lossy(), tasks_dir) {
        server_env.extend(env);
    }
    hosted::McpServer { program, env: server_env, on_lost }
}

/// What a broken connection to the host does: the job notes it and its
/// thread stops (DEV-901). A thread that waits for an answer goes on: the
/// job that takes it over opens the connection again (DEV-1259,
/// [`resumed_on_host`]). A headless agent there (DEV-911) runs over an
/// ssh connection of its own, which goes on without lotar's MCP server
/// (DEV-931); its guard stops it only when that one breaks too.
pub(super) fn lost_host_connection(job_id: &str, session: &str, ssh: crate::services::agent_hosts::Ssh, thread: bool) -> Box<dyn Fn(&str) + Send> {
    let (job_id, session) = (job_id.to_string(), session.to_string());
    Box::new(move |why: &str| {
        let waits = WAITING_ON_HOST.lock().is_ok_and(|waiting| waiting.values().any(|entry| entry.job_id == job_id));
        if waits {
            let note = format!("{why} while its thread waits for an answer; the job that takes the answer opens it again.");
            update_job(&job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
            return;
        }
        let mut note = if thread {
            format!("{why}; the thread stops.")
        } else {
            format!("{why}; the agent there goes on without lotar's MCP tools, and the job fails when its turn ends.")
        };
        if thread
            && let Some(thread) = host_thread(&session, &ssh)
            && let Err(err) = host_thread_backend().stop_host_thread(&thread, why)
        {
            note = format!("{why}; stopping its thread on {} failed: {err}", ssh.target);
        }
        update_job(&job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    })
}

/// The thread of the job's session on its host, routed there.
pub(super) fn host_thread(session: &str, ssh: &crate::services::agent_hosts::Ssh) -> Option<String> {
    let thread = crate::services::agent_runner::registry().load(session).ok()?.agent_session?;
    host_thread_backend().route_thread(&thread, ssh);
    Some(thread)
}

/// The end of a job on a host (DEV-901): a stopped job's thread stops there,
/// and the commits come back to this machine. A thread that waits for an answer
/// keeps its worktree there; a headless agent's (DEV-931) comes back whole.
/// Commits that can't come back hand the ticket back with why.
pub(super) fn finish_on_host(job_id: &str, ticket_id: &str, mut hosted: hosted::Hosted, end: RunEnd, session: &str) -> RunEnd {
    let progress = |note: &str| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.to_string()));
        });
    };
    let thread = if hosted.thread { host_thread(session, &hosted.ssh) } else { None };
    crate::services::agent_hosts::release(job_id);
    // A cancelled job's thread stops like any other's, below.
    let end = match end {
        RunEnd::WaitingForAnswer(_) if should_stop_job(job_id) => RunEnd::Stopped,
        end => end,
    };
    // A headless agent's turn is over (DEV-931): what it left there is
    // committed and all comes back, so the answered job runs on either
    // machine.
    if !hosted.thread
        && let RunEnd::WaitingForAnswer(message) = end
    {
        let note = match hosted.bring_back(ticket_id, true) {
            Ok(notes) => {
                for note in notes {
                    progress(&note);
                }
                format!("It ran on {}; its commits, with what it left uncommitted there, are on this machine.", hosted.name)
            }
            Err(err) => format!("It ran on {}; its commits didn't come back to this machine: {err}. Its worktree stays there.", hosted.name),
        };
        return RunEnd::WaitingForAnswer(format!("{message}\n\n{note}"));
    }
    if let RunEnd::WaitingForAnswer(message) = end {
        let name = hosted.name.clone();
        let note = match hosted.bring_back_so_far(ticket_id) {
            Ok(notes) => {
                for note in notes {
                    progress(&note);
                }
                format!("Its commits so far are on this machine; its worktree and lotar's MCP connection stay on {name} for the answer.")
            }
            Err(err) => format!("Its commits didn't come back to this machine: {err}. Its worktree stays on {name}."),
        };
        wait_on_host(ticket_id, job_id, thread, hosted);
        return RunEnd::WaitingForAnswer(format!("{message}\n\nThe thread runs on {name}. {note}"));
    }
    let lost = hosted.lost();
    if (lost.is_some() || should_stop_job(job_id) || matches!(end, RunEnd::Stopped))
        && let Some(thread) = thread.as_ref()
        && let Err(err) = host_thread_backend().stop_host_thread(thread, "lotar's job stopped")
    {
        progress(&format!("Could not stop the thread {thread} on {}: {err}", hosted.name));
    }
    let good = matches!(end, RunEnd::Exited(Some(0))) && lost.is_none() && !should_stop_job(job_id);
    // A headless agent that ended its turn after its MCP connection broke may
    // have lost its ticket changes, a review's verdict among them: its job
    // fails rather than send the ticket on (DEV-983).
    let end = match (end, lost) {
        (RunEnd::Exited(Some(0)), Some(why)) if !should_stop_job(job_id) => {
            RunEnd::Failed(format!("{why} during the job: its changes to the ticket after that may be missing, so the job doesn't count as done."))
        }
        (end, _) => end,
    };
    // A headless agent or thread taken over after lotar restarted ran
    // without lotar's MCP connection (a thread's socket went with the old ssh
    // connection), and the lotar CLI there sees no tickets: its ticket
    // changes may be missing, so its job fails too (DEV-983, DEV-1115). What
    // it did there still comes back.
    let end = match end {
        RunEnd::Exited(Some(0)) if !hosted.has_mcp() && !should_stop_job(job_id) => RunEnd::Failed(format!(
            "It went on on {} without lotar's MCP connection after lotar restarted, and the lotar CLI there sees no tickets: its changes to the ticket may be missing, so the job doesn't count as done.",
            hosted.name
        )),
        end => end,
    };
    match hosted.bring_back(ticket_id, good) {
        Ok(notes) => {
            for note in notes {
                progress(&note);
            }
            end
        }
        Err(err) => {
            let message = format!("The commits of {ticket_id} on {} didn't come back to this machine: {err}. Its worktree stays there.", hosted.name);
            if good {
                RunEnd::HandedBack(message)
            } else {
                progress(&message);
                end
            }
        }
    }
}

/// Host jobs whose thread waits for an answer, by ticket (DEV-901): the job
/// that takes the answered thread over gets its worktree and MCP connection
/// on the host and brings its commits back at its end.
pub(super) static WAITING_ON_HOST: LazyLock<Mutex<HashMap<String, WaitingOnHost>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A host job whose thread waits for an answer.
pub(super) struct WaitingOnHost {
    pub(super) job_id: String,
    /// The waiting T3 Code thread, routed to the host.
    pub(super) thread: Option<String>,
    /// The tasks directory and the ticket's status and assignee as the
    /// job's end left them with the question (DEV-929); unset until then.
    pub(super) question: Option<(std::path::PathBuf, (String, Option<String>))>,
    pub(super) hosted: hosted::Hosted,
}

/// The hosts, by name, where a host job's thread waits for an answer (DEV-990).
#[cfg(feature = "t3")]
pub(super) fn hosts_waited_on() -> Vec<String> {
    WAITING_ON_HOST.lock().map(|waiting| waiting.values().map(|entry| entry.hosted.name.clone()).collect()).unwrap_or_default()
}

/// The job's thread waits on its host for an answer. An earlier job's wait
/// for the ticket ends (DEV-1198): its thread stops there, so it doesn't
/// run on without its MCP connection. In this job's worktree its commits
/// come back with this one's; in another, they come back first.
pub(super) fn wait_on_host(ticket_id: &str, job_id: &str, thread: Option<String>, hosted: hosted::Hosted) {
    let Ok(mut waiting) = WAITING_ON_HOST.lock() else {
        return;
    };
    let earlier = waiting.keys().find(|key| crate::storage::identity::aliases_match(key, ticket_id)).cloned().and_then(|key| waiting.remove(&key));
    let shared = earlier.as_ref().is_some_and(|earlier| earlier.hosted.same_checkout(&hosted));
    let same_thread = earlier.as_ref().is_some_and(|earlier| earlier.thread.is_some() && earlier.thread == thread);
    waiting.insert(ticket_id.to_string(), WaitingOnHost { job_id: job_id.to_string(), thread, question: None, hosted });
    drop(waiting);
    let Some(mut earlier) = earlier else {
        return;
    };
    let why = format!("lotar's job {job_id} of {ticket_id} waits for an answer on {} now", earlier.hosted.name);
    let waited = earlier.job_id.clone();
    let tasks_dir = earlier.question.as_ref().map(|(dir, _)| dir.clone());
    let notes = if shared {
        earlier.hosted.close();
        if same_thread {
            earlier.thread = None;
        }
        stop_waiting_thread(&earlier, ticket_id, tasks_dir.as_deref(), &why).into_iter().collect()
    } else {
        end_wait_on_host(earlier, ticket_id, tasks_dir.as_deref(), &why)
    };
    for note in notes {
        update_job(&waited, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// Record the ticket's state the job's end left with its question, so a
/// later look sees when the question is dropped (DEV-929).
pub(super) fn note_question_on_host(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path) {
    let Some(state) = ticket_state(tasks_dir, ticket_id) else {
        return;
    };
    if let Ok(mut waiting) = WAITING_ON_HOST.lock()
        && let Some(entry) = waiting.values_mut().find(|entry| entry.job_id == job_id)
    {
        entry.question = Some((tasks_dir.to_path_buf(), state));
    }
}

pub(super) fn take_waiting_on_host(ticket_id: &str) -> Option<WaitingOnHost> {
    let mut waiting = WAITING_ON_HOST.lock().ok()?;
    let key = waiting.keys().find(|key| crate::storage::identity::aliases_match(key, ticket_id))?.clone();
    waiting.remove(&key)
}

/// A new job of a ticket whose thread waited for an answer on a host and
/// wasn't taken over (DEV-901): the waiting job ends there
/// ([`end_wait_on_host`]) before this one starts.
pub(super) fn collect_waiting_on_host(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path) {
    let Some(entry) = take_waiting_on_host(ticket_id) else {
        return;
    };
    for note in end_wait_on_host(entry, ticket_id, Some(tasks_dir), &format!("lotar's job {job_id} took {ticket_id} over")) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// End the tasks directory's host jobs whose question is gone (DEV-929):
/// the ticket is done, or no longer has the status or assignee the question
/// left. A new job or takeover that took the entry first wins, also one
/// that runs but hasn't taken it yet: a takeover moves the ticket to its
/// agent before its job reaches [`resumed_on_host`].
#[cfg(any(feature = "t3", test))]
pub(super) fn close_dropped_waits_on_host(tasks_dir: &std::path::Path) {
    let canonical = |path: &std::path::Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let here = canonical(tasks_dir);
    let questions: Vec<(String, String, (String, Option<String>))> = match WAITING_ON_HOST.lock() {
        Ok(waiting) => waiting
            .iter()
            .filter_map(|(ticket, entry)| {
                let (dir, state) = entry.question.as_ref()?;
                (canonical(dir) == here).then(|| (ticket.clone(), entry.job_id.clone(), state.clone()))
            })
            .collect(),
        Err(_) => return,
    };
    for (ticket_id, job_id, asked) in questions {
        if AgentJobService::has_active_job_in(tasks_dir, &ticket_id) {
            continue;
        }
        let why = if ticket_done_state(tasks_dir, &ticket_id) == Some(true) {
            format!("{ticket_id} is done")
        } else {
            match ticket_state(tasks_dir, &ticket_id) {
                Some(now) if now != asked => format!("{ticket_id} no longer waits for the answer"),
                Some(_) => continue,
                None => format!("{ticket_id} is gone"),
            }
        };
        let entry = WAITING_ON_HOST.lock().ok().and_then(|mut waiting| {
            let same = waiting.get(&ticket_id).is_some_and(|entry| entry.job_id == job_id);
            same.then(|| waiting.remove(&ticket_id)).flatten()
        });
        let Some(entry) = entry else { continue };
        for note in end_wait_on_host(entry, &ticket_id, Some(tasks_dir), &why) {
            update_job(&job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
    }
}

/// End a host job's wait for an answer `why`: what its thread committed
/// there since comes back first and its MCP connection closes; then the
/// thread stops there (DEV-929), so an answer in it no longer runs it
/// without its worktree. A stop that fails is also commented on the
/// ticket. The notes for the job log.
pub(super) fn end_wait_on_host(mut entry: WaitingOnHost, ticket_id: &str, tasks_dir: Option<&std::path::Path>, why: &str) -> Vec<String> {
    let mut notes = entry.hosted.bring_back(ticket_id, false).unwrap_or_else(|err| {
        vec![format!(
            "What the earlier thread of {ticket_id} committed on {} after its question didn't come back: {err}. Its commits up to the question are here.",
            entry.hosted.name
        )]
    });
    notes.extend(stop_waiting_thread(&entry, ticket_id, tasks_dir, why));
    notes
}

/// Stop the thread of a host job that waited for an answer, `why`; a stop
/// that fails is also commented on the ticket in `tasks_dir`. The note for
/// the job log.
fn stop_waiting_thread(entry: &WaitingOnHost, ticket_id: &str, tasks_dir: Option<&std::path::Path>, why: &str) -> Option<String> {
    let (thread, waited, host) = (entry.thread.as_ref()?, &entry.job_id, &entry.hosted.name);
    match host_thread_backend().stop_host_thread(thread, why) {
        Ok(()) => Some(format!("Stopped the thread {thread} of the job {waited} that waited for an answer on {host}: {why}.")),
        Err(err) => {
            let note = format!(
                "Could not stop the thread {thread} of the job {waited} that waits for an answer on {host} ({why}): {err}. Stop it there: an answer in it runs it without its worktree."
            );
            if let Some(tasks_dir) = tasks_dir {
                let _ = TaskService::add_comment_with_context(
                    &mut Storage::new(tasks_dir),
                    ticket_id,
                    &note,
                    crate::services::task_service::CommentContext::automation(),
                );
            }
            Some(note)
        }
    }
}

/// The host a taken-over job runs on (DEV-901): the waiting job's worktree
/// and MCP connection there, else (lotar restarted meanwhile) its worktree
/// alone, for a `t3` thread (`thread`) or a headless agent (DEV-931). The
/// job holds a slot there and brings the commits back. A connection that
/// broke while the thread waited opens again for this job (DEV-1198); one
/// that can't stays lost, so a run that ends well still fails.
pub(super) fn resumed_on_host(
    job_id: &str,
    ticket_id: &str,
    host: Option<&str>,
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
    thread: bool,
    session: &str,
) -> Option<hosted::Hosted> {
    let waited = take_waiting_on_host(ticket_id).map(|entry| entry.hosted).map(|mut hosted| {
        if let Some(why) = hosted.lost() {
            let on_lost = lost_host_connection(job_id, session, hosted.ssh.clone(), hosted.thread);
            let note = match hosted.reopen_lost_bridge(on_lost) {
                Ok(_) => format!("{why} while the thread waited; it is open again."),
                Err(err) => format!("{why} while the thread waited, and it didn't open again: {err}. Its changes to the ticket may be missing, so the job doesn't count as done."),
            };
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
        hosted
    });
    let hosted = waited.or_else(|| {
        let name = host?;
        let host = config.agent().agent_hosts.get(name)?;
        let (worktree, branch) =
            JOB_REGISTRY.lock().ok()?.jobs.get(job_id).and_then(|state| Some((state.record.worktree_path.clone()?, state.record.worktree_branch.clone()?)))?;
        let root = resolve_repo_root(tasks_dir)?;
        let checkout = hosted::Checkout { repo_root: &root, worktree: std::path::Path::new(&worktree), branch: &branch };
        hosted::Hosted::attach(name, host, &checkout, thread)
            .map_err(|err| {
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(format!("Its commits on {name} can't come back: {err}")));
                });
            })
            .ok()
    })?;
    crate::services::agent_hosts::assign_resumed(job_id, &hosted.name);
    let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf());
    let logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent().agent_logs_dir.as_deref());
    let _ = AgentLogService::update_header(&workspace_root, logs_dir.as_deref(), job_id, |header| header.host = Some(hosted.name.clone()));
    Some(hosted)
}

/// The agent host the job was placed on, with the definition that admitted
/// this job (DEV-978): a queued job is placed with the config as it is when
/// it starts, not its saved one, and a later placement doesn't change it. A
/// job resumed there: the current config's, else the saved one's. No
/// definition: the host is gone, and the job takes the gated way to this machine.
pub(super) fn placed_host(
    job_id: &str,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
) -> Option<(String, Option<crate::config::types::AgentHostConfig>)> {
    let (name, admitted) = crate::services::agent_hosts::job_placement(job_id)?;
    let host = admitted
        .or_else(|| {
            let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
            crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?.agent().agent_hosts.get(&name).cloned()
        })
        .or_else(|| config.agent().agent_hosts.get(&name).cloned());
    Some((name, host))
}

/// The waiting job takes a slot on this machine when its gates are open and
/// one is free: `None`, and it counts from now on; else why it waits. The
/// jobs of all processes that wait so hold no slot, and claim one at a
/// time under a shared lock (DEV-978). Its provider's slot is taken in the
/// machine's ledger, and it stops waiting under the ledger's lock, so a
/// worker in another tasks folder counts it (DEV-1108).
pub(super) fn claim_mac_slot(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, is_merge_job: bool) -> Option<String> {
    // A `light` profile's job passes the CPU load hold and the load supervisor (DEV-1266).
    let agent = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.agent_profile.clone()));
    let light = profile_light(tasks_dir, ticket_id, agent.as_deref(), is_merge_job);
    let Some(_lock) = crate::services::agent_active_jobs::lock_mac_slots() else {
        return Some("waits for a slot on this machine: another job claims one".to_string());
    };
    if let Some(hold) = crate::services::launch_gate::first_hold(tasks_dir, JobKind { light, merge: is_merge_job }) {
        return Some(format!("waits for {} on this machine: {}", hold.waits_for, hold.description));
    }
    let (own, providers, provider) = JOB_REGISTRY
        .lock()
        .map(|registry| {
            (slot_jobs(&registry), own_providers(&registry), registry.jobs.get(job_id).map(|state| state.scope.provider.clone()).unwrap_or_default())
        })
        .unwrap_or_default();
    // Back from its host, the job counts under the provider gate again
    // once it claims a slot here (DEV-1101); until then it counts nowhere.
    // The ledger is taken after the registry's lock is let go.
    let mut slots = crate::services::provider_gate::ProviderSlots::admit(tasks_dir, &providers);
    let why = slots.wait_reason(&provider).or_else(|| AgentQueueService::mac_slot_wait_reason(tasks_dir, ticket_id, job_id, &own, light).ok().flatten());
    if let Some(why) = why {
        return Some(format!("waits for a slot on this machine: {why}"));
    }
    slots.reserve(tasks_dir, ticket_id, &provider);
    crate::services::agent_active_jobs::clear_mac_waiting(tasks_dir, job_id);
    None
}

/// Wait until this machine takes a job its agent host couldn't take (DEV-901,
/// DEV-978); `false` when it was cancelled meanwhile.
pub(super) fn wait_for_mac_slot(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, is_merge_job: bool) -> bool {
    // Each kind of wait is noted once, not each changed reading.
    let mut noted: Option<String> = None;
    loop {
        match claim_mac_slot(job_id, tasks_dir, ticket_id, is_merge_job) {
            None => return true,
            Some(why) if noted.as_deref() != why.split(':').next() => {
                update_job(job_id, |state| {
                    let mut text = why.clone();
                    if let Some(first) = text.get_mut(..1) {
                        first.make_ascii_uppercase();
                    }
                    record_and_emit(state, "agent_job_progress", Some(text));
                });
                noted = why.split(':').next().map(str::to_string);
            }
            Some(_) => {}
        }
        if wait_cancelled(job_id, tasks_dir) {
            crate::services::agent_active_jobs::clear_mac_waiting(tasks_dir, job_id);
            return false;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Why a job for the ticket waits under `agent.worktree.max_parallel_jobs`:
/// the queue worker's rule, with the jobs that hold this process's slots.
/// A `light` job passes the load supervisor (DEV-1266).
pub(super) fn slot_wait_reason(registry: &JobRegistry, tasks_dir: &std::path::Path, ticket_id: &str, light: bool) -> LoTaRResult<Option<String>> {
    crate::services::agent_queue_service::AgentQueueService::slot_wait_reason(tasks_dir, ticket_id, &slot_jobs(registry), light)
}

/// [`slot_wait_reason`], but a job this machine has no slot for runs on its
/// profile's agent host when that has room (DEV-901): `None`, and the job
/// holds a slot there. Else why it waits, with why not on the host.
pub(super) fn host_or_wait(
    registry: &JobRegistry,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    agent: Option<&str>,
    job_id: &str,
    light: bool,
) -> LoTaRResult<Option<String>> {
    let Some(reason) = slot_wait_reason(registry, tasks_dir, ticket_id, light)? else {
        return Ok(None);
    };
    Ok(host_or(tasks_dir, ticket_id, agent, job_id, reason))
}

/// This machine can't take the job for `reason`: it runs on its profile's agent
/// host when that has room, `None`, and holds a slot there; else `reason`,
/// with why not on the host.
pub(super) fn host_or(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, job_id: &str, reason: String) -> Option<String> {
    match place_on_host(tasks_dir, ticket_id, agent, &HashMap::new(), true) {
        Some(Ok(placement)) => {
            crate::services::agent_hosts::assign(job_id, placement);
            None
        }
        Some(Err(why)) => Some(format!("{reason}; {why}")),
        None => Some(reason),
    }
}

/// Whether this machine takes no new job now: a launch gate holds a job
/// of this kind (DEV-1212), such as memory or CPU (DEV-623, DEV-978), which
/// a `light` job passes when only CPU is short (DEV-1266), or disk
/// (DEV-837), which a merge job passes: a merged ticket's worktree goes,
/// which frees disk.
pub(super) fn mac_held(tasks_dir: &std::path::Path, is_merge_job: bool, light: bool) -> bool {
    crate::services::launch_gate::first_hold(tasks_dir, JobKind { light, merge: is_merge_job }).is_some()
}

/// Whether a job this machine holds back may go to its agent host: only
/// gates whose holds an agent host takes hold it, such as memory or CPU,
/// not disk (DEV-978). A hosted job sets up its worktree here first, which
/// a full disk would fail; a merge job passes the disk gate.
pub(super) fn host_takes_held(tasks_dir: &std::path::Path, is_merge_job: bool, light: bool) -> bool {
    let job = JobKind { light, merge: is_merge_job };
    let holds: Vec<_> = crate::services::launch_gate::holds(tasks_dir).into_iter().filter(|hold| hold.holds(job)).collect();
    !holds.is_empty() && holds.iter().all(|hold| hold.host_takes)
}

/// While this machine is held (DEV-978) or the job's provider is full on it
/// (DEV-1101), the job runs on its profile's agent host when that has room:
/// `true`, and the job holds a slot there.
pub(super) fn host_while_held(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, job_id: &str) -> bool {
    match place_on_host(tasks_dir, ticket_id, agent, &HashMap::new(), true) {
        Some(Ok(placement)) => {
            crate::services::agent_hosts::assign(job_id, placement);
            true
        }
        _ => false,
    }
}

/// Where a job of `agent` on the ticket may run now this machine is full or
/// held (see [`crate::services::agent_hosts::place`]); `taken` holds the
/// placements a queue pass made so far.
pub(crate) fn place_on_host(
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    agent: Option<&str>,
    taken: &HashMap<String, usize>,
    may_wake: bool,
) -> Option<Result<crate::services::agent_hosts::Placement, String>> {
    crate::services::agent_hosts::place(tasks_dir, ticket_id, agent, taken, || saved_job_summaries(tasks_dir), host_check, may_wake)
}

/// What a host needs to take a job of the profile: this machine's T3 Code for a
/// `t3` thread (DEV-901), the programs of a `claude`/`codex` agent run there
/// over ssh (DEV-911). Else what is missing for it (DEV-931).
pub(super) fn host_check(profile: &AgentProfileDetail) -> Result<crate::services::agent_hosts::Check, String> {
    let kind: AgentRunnerKind = profile.runner.parse().map_err(|_| format!("lotar has no runner {}", profile.runner))?;
    if let Some(check) = runner_backend(kind).host_check() {
        return check;
    }
    let agent = harness_agent(kind).ok_or_else(|| format!("a {} job doesn't run on an agent host", profile.runner))?;
    let table = crate::services::agent_runner::job_agent_table(agent, profile).map_err(|err| format!("no {agent} agent command to run there: {err}"))?;
    let spec = table.get(agent).map_err(|err| format!("no {agent} agent command to run there: {err}"))?;
    Ok(crate::services::agent_hosts::Check::Programs(hosted::remote_programs(spec)))
}

/// The jobs (ticket, job id) that hold one of this process's slots: those
/// dispatched or still running, not those waiting in its queue.
pub(super) fn slot_jobs(registry: &JobRegistry) -> Vec<(String, String)> {
    let waiting: HashSet<&str> = registry.pending_queue.iter().map(|pending| pending.job_id.as_str()).collect();
    let mut jobs: HashSet<(String, String)> =
        registry.active_by_ticket.iter().filter(|(_, job)| !waiting.contains(job.as_str())).map(|(ticket, job)| (ticket.clone(), job.clone())).collect();
    jobs.extend(registry.jobs.iter().filter(|(_, state)| state.worker_running).map(|(job, state)| (state.record.ticket_id.clone(), job.clone())));
    jobs.into_iter().collect()
}
