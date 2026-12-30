//! A review job's verdict from its own comment (DEV-1356): a reviewer that
//! wrote "Review: passed" but forgot `--tag review-passed` still passes.

use super::*;

/// The tag a passed review sets; [`REVIEW_BLOCKED_TAG`] is the blocking one.
pub(super) const REVIEW_PASSED_TAG: &str = "review-passed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Passed,
    Blocking,
}

impl Verdict {
    fn tag(self) -> &'static str {
        match self {
            Self::Passed => REVIEW_PASSED_TAG,
            Self::Blocking => REVIEW_BLOCKED_TAG,
        }
    }
}

/// The verdict a comment opens with: "Review: passed" and "Review: nothing
/// to review" pass, "Review: blocking" (or "blocked") blocks, also in bold or
/// as a heading. The verdict must stand apart from what follows: it ends the
/// line, or a punctuation mark and a space follow it (`.`, `,`, `;`, `:`,
/// `!`, `)`), or a space and a dash or bracket (`Review: passed - all ran`,
/// `Review: passed (one nit)`), or an en or em dash. "Review: passed over the
/// parser" and "Review: passed-looking" are none. A `lotar comment --review`
/// verdict counts too; when it and the text disagree, blocking wins.
pub(super) fn comment_verdict(comment: &crate::types::TaskComment) -> Option<Verdict> {
    let structured = comment.review.as_ref().and_then(|review| match review.verdict.trim() {
        "pass" => Some(Verdict::Passed),
        "block" => Some(Verdict::Blocking),
        _ => None,
    });
    let text = text_verdict(&comment.text);
    if structured == Some(Verdict::Blocking) || text == Some(Verdict::Blocking) { Some(Verdict::Blocking) } else { structured.or(text) }
}

fn text_verdict(text: &str) -> Option<Verdict> {
    let first = text.lines().find(|line| !line.trim().is_empty())?;
    let plain: String = first.chars().filter(|c| !matches!(c, '*' | '_' | '#' | '`')).collect::<String>().trim().to_lowercase();
    let rest = plain.strip_prefix("review:")?.trim_start();
    let says = |verdict: &str| rest.strip_prefix(verdict).is_some_and(stands_apart);
    if says("passed") || says("nothing to review") {
        Some(Verdict::Passed)
    } else if says("blocking") || says("blocked") {
        Some(Verdict::Blocking)
    } else {
        None
    }
}

/// Whether the text after a verdict word separates it from the next word.
fn stands_apart(after: &str) -> bool {
    let ends = |rest: &str| rest.is_empty() || rest.starts_with(char::is_whitespace);
    let mut chars = after.chars();
    match chars.next() {
        None => true,
        Some('.' | ',' | ';' | ':' | '!' | ')') => ends(chars.as_str()),
        Some('\u{2013}' | '\u{2014}') => true,
        Some(c) if c.is_whitespace() => {
            let after = after.trim_start();
            let mut chars = after.chars();
            match chars.next() {
                None | Some('(' | '\u{2013}' | '\u{2014}') => true,
                Some('-') => ends(chars.as_str()),
                _ => false,
            }
        }
        _ => false,
    }
}

/// The verdict of the comments job `job_id` posted (their `job`); with both,
/// blocking wins. Deleted comments and any other comment never count.
pub(super) fn own_verdict(comments: &[crate::types::TaskComment], job_id: &str) -> Option<Verdict> {
    let own = |comment: &&crate::types::TaskComment| comment.deleted_at.is_none() && comment.job.as_deref() == Some(job_id);
    let verdicts: Vec<Verdict> = comments.iter().filter(own).filter_map(comment_verdict).collect();
    if verdicts.contains(&Verdict::Blocking) { Some(Verdict::Blocking) } else { verdicts.first().copied() }
}

/// The verdict review job `job_id` left: its own, else that of the paused job
/// whose thread it continues (DEV-1838). T3 Code's resumed turn, or a retry in
/// the same thread, often has nothing left to say once the comment is there.
/// The nearest job with a verdict decides.
fn round_verdict(task: &crate::api_types::TaskDTO, tasks_dir: &std::path::Path, job_id: &str) -> Option<Verdict> {
    own_verdict(&task.comments, job_id).or_else(|| {
        let another = |comment: &crate::types::TaskComment| comment.job.is_some() && comment.deleted_at.is_none() && comment_verdict(comment).is_some();
        if !task.comments.iter().any(another) {
            return None;
        }
        let jobs = saved_job_summaries(tasks_dir).into_iter().filter(|job| crate::storage::identity::aliases_match(&job.header.ticket_id, &task.id)).collect();
        continued_jobs(jobs, job_id).iter().find_map(|job| own_verdict(&since_last_move(task), job))
    })
}

/// Whether review job `job_id` gave its verdict, in a comment
/// ([`round_verdict`]) or as a tag set while it ran. One that didn't
/// complete only blocks.
pub(super) fn gave_verdict(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, completed: bool) -> bool {
    let Some(record) = job_record(job_id).filter(|record| is_review_job(tasks_dir, ticket_id, record.agent_profile.as_deref())) else {
        return false;
    };
    let Ok(task) = TaskService::get(&Storage::new(tasks_dir), ticket_id, None) else {
        return false;
    };
    let counts = |verdict: Verdict| completed || verdict == Verdict::Blocking;
    round_verdict(&task, tasks_dir, job_id).is_some_and(counts)
        || [Verdict::Passed, Verdict::Blocking].into_iter().any(|verdict| counts(verdict) && tagged_since(&task, verdict.tag(), &record.created_at))
}

/// Whether the ticket has the tag and got it at `since` (RFC 3339) or later.
fn tagged_since(task: &crate::api_types::TaskDTO, tag: &str, since: &str) -> bool {
    let names = |tags: &str| tags.split(',').any(|name| name.trim().eq_ignore_ascii_case(tag));
    let Ok(since) = crate::utils::time::parse_rfc3339(since) else {
        return false;
    };
    task.tags.iter().any(|name| names(name))
        && task.history.iter().filter(|entry| crate::utils::time::parse_rfc3339(&entry.at).is_ok_and(|at| at >= since)).any(|entry| {
            let mut changes = entry.changes.iter().filter(|change| change.field == "tags");
            changes.any(|change| change.new.as_deref().is_some_and(names) && !change.old.as_deref().is_some_and(names))
        })
}

/// The ticket's comments since its status last changed: a move ends the
/// review round, also when a person did the rework without a job.
fn since_last_move(task: &crate::api_types::TaskDTO) -> Vec<crate::types::TaskComment> {
    let moves = task.history.iter().filter(|entry| entry.changes.iter().any(|change| change.field == "status"));
    let moved = moves.filter_map(|entry| crate::utils::time::parse_rfc3339(&entry.at).ok()).max();
    let since =
        |comment: &&crate::types::TaskComment| moved.is_none_or(|moved| crate::utils::time::parse_rfc3339(&comment.date).is_ok_and(|date| date >= moved));
    task.comments.iter().filter(since).cloned().collect()
}

/// The paused jobs whose thread `job_id` continues, newest first, from the
/// ticket's job logs: each ran right before the next one, on the same profile
/// and runner. Any other job in between (a rework, a review that ended) ends
/// the round. A job without a thread (a retry that only makes the commit, or
/// one paused before its session started) is passed over.
fn continued_jobs(mut jobs: Vec<Arc<crate::services::agent_log_service::SavedJob>>, job_id: &str) -> Vec<String> {
    jobs.sort_by_cached_key(|job| std::cmp::Reverse(crate::utils::time::parse_rfc3339(&job.header.created_at).ok()));
    let thread_of = |job: &Arc<crate::services::agent_log_service::SavedJob>| job.status.as_ref().and_then(|status| status.agent_session.clone());
    let mut jobs = jobs.into_iter().skip_while(|job| job.header.job_id != job_id);
    let Some(ending) = jobs.next() else {
        return Vec::new();
    };
    let mut thread = thread_of(&ending);
    let mut continued = Vec::new();
    for job in jobs {
        let paused = job.status.as_ref().is_some_and(|status| status.status == AgentJobStatus::Paused.as_str());
        if !paused || job.header.agent_profile != ending.header.agent_profile || job.header.runner != ending.header.runner {
            break;
        }
        let Some(ran_in) = thread_of(&job) else {
            continue;
        };
        if thread.get_or_insert_with(|| ran_in.clone()) != &ran_in {
            break;
        }
        continued.push(job.header.job_id.clone());
    }
    continued
}

/// The tags with the verdict's tag added, or `None` when they need none: a
/// tag the reviewer set stays, and a pass adds nothing to a blocking tag
/// (with both verdicts, blocking wins).
pub(super) fn tags_with_verdict(tags: &[String], verdict: Verdict) -> Option<Vec<String>> {
    let tagged = |tag: &str| tags.iter().any(|existing| existing.trim().eq_ignore_ascii_case(tag));
    if tagged(verdict.tag()) || tagged(REVIEW_BLOCKED_TAG) {
        return None;
    }
    Some(tags.iter().cloned().chain([verdict.tag().to_string()]).collect())
}

/// When a review job completes (its profile or the ticket's stage says
/// review, [`is_review_job`]), the verdict its own comment states becomes its
/// tag, before the end rules read the tags. The tag goes on the ticket as it
/// is then: a write that finds the ticket changed since it was read reads it
/// again, and one a busy storage lock refuses runs again for a bounded time
/// (DEV-1837). A ticket reassigned while the job ran is in its next stage, whose
/// end rules skip it too (DEV-566): it gets no tag. A job that failed
/// (`completed` false) gets only a blocking verdict, so its `job_failed`
/// rules can send the work back; its pass never queues a merge.
pub(super) fn tag_verdict_from_comment(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, job: Option<&AutomationJobContext>, completed: bool) {
    let agent = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.record.agent_profile.clone()));
    let Some(agent) = agent else {
        return;
    };
    if let Some(note) = tag_verdict(job_id, ticket_id, tasks_dir, agent.as_deref(), job, completed) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// [`tag_verdict_from_comment`] for a job end kept while its ticket couldn't
/// be read (DEV-1201, DEV-1375): replayed, it gets the verdict its job's end
/// would have given, before its end rules run. Its job may have left this
/// process, so the kept end names its profile.
pub(crate) fn tag_kept_review_verdict(tasks_dir: &std::path::Path, ticket_id: &str, event: AutomationEvent, job: &AutomationJobContext) {
    let completed = match event {
        AutomationEvent::JobCompleted => true,
        AutomationEvent::JobFailed => false,
        _ => return,
    };
    if let Some(note) = tag_verdict(&job.job_id, ticket_id, tasks_dir, job.agent.as_deref(), Some(job), completed) {
        eprintln!("{note}");
    }
}

/// Tag the verdict of review job `job_id` ([`round_verdict`]); the note to log.
fn tag_verdict(
    job_id: &str,
    ticket_id: &str,
    tasks_dir: &std::path::Path,
    agent: Option<&str>,
    job: Option<&AutomationJobContext>,
    completed: bool,
) -> Option<String> {
    if !is_review_job(tasks_dir, ticket_id, agent) {
        return None;
    }
    let mut storage = Storage::new(tasks_dir);
    let mut note = None;
    for _ in 0..5 {
        let Ok(task) = TaskService::get(&storage, ticket_id, None) else {
            break;
        };
        if job.is_some_and(|job| crate::services::automation_service::reassigned_during_job(job, task.assignee.as_deref())) {
            break;
        }
        let Some(verdict) = round_verdict(&task, tasks_dir, job_id).filter(|verdict| completed || *verdict == Verdict::Blocking) else {
            break;
        };
        let Some(tags) = tags_with_verdict(&task.tags, verdict) else {
            break;
        };
        let tag = verdict.tag();
        let patch = crate::api_types::TaskUpdate { tags: Some(tags), ..Default::default() };
        // Only on the ticket as read: a tag written meanwhile isn't lost.
        let context = crate::services::task_service::TaskUpdateContext {
            expected_modified: Some(task.modified.clone()),
            ..crate::services::task_service::TaskUpdateContext::automation_disabled()
        };
        let write = || TaskService::update_with_context(&mut storage, ticket_id, patch.clone(), context.clone());
        match crate::services::automation_service::retry_while_busy(write) {
            Ok(_) => {
                note = Some(format!("The review's own comment gives its verdict: {ticket_id} tagged {tag}"));
                break;
            }
            Err(LoTaRError::Conflict(_)) => continue,
            Err(err) => {
                note = Some(format!("The review's own comment gives its verdict, but tagging {ticket_id} {tag} failed: {err}"));
                break;
            }
        }
    }
    note
}

impl AgentJobService {
    /// The T3 Code thread job `job_id` runs in: its harnessmux session's
    /// agent session, from this process's job or the job's record.
    pub fn job_thread(tasks_dir: &std::path::Path, job_id: &str) -> Option<String> {
        let session = JOB_REGISTRY
            .lock()
            .ok()
            .and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.session_id.clone()))
            .or_else(|| crate::services::agent_active_jobs::find_record(tasks_dir, job_id).and_then(|job| job.session_id))?;
        crate::services::agent_runner::registry().load(&session).ok()?.agent_session
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(job: Option<&str>, text: &str) -> crate::types::TaskComment {
        let mut comment = crate::types::TaskComment::new("2026-12-12T10:00:00Z".into(), Some("claude".into()), text.into());
        comment.job = job.map(str::to_string);
        comment
    }

    #[test]
    fn a_comment_opening_with_a_verdict_gives_it() {
        assert_eq!(text_verdict("Review: passed. Every Done when item holds."), Some(Verdict::Passed));
        assert_eq!(text_verdict("**Review: passed**\n\n- checks ran"), Some(Verdict::Passed));
        assert_eq!(text_verdict("**Review:** passed"), Some(Verdict::Passed));
        assert_eq!(text_verdict("Review: passed - all checks ran"), Some(Verdict::Passed));
        assert_eq!(text_verdict("Review: passed (one nit)"), Some(Verdict::Passed));
        assert_eq!(text_verdict("Review: nothing to review"), Some(Verdict::Passed));
        assert_eq!(text_verdict("Review: blocking. The test is missing."), Some(Verdict::Blocking));
        assert_eq!(text_verdict("Review: blocked: no test"), Some(Verdict::Blocking));
        assert_eq!(text_verdict("## Review: Blocking"), Some(Verdict::Blocking));
        assert_eq!(text_verdict("Review finding fixed: Review: passed"), None);
        assert_eq!(text_verdict("Looked again, Review: passed"), None);
        assert_eq!(text_verdict("Review: needs a person"), None);
    }

    #[test]
    fn a_verdict_word_running_on_into_a_sentence_is_none() {
        assert_eq!(text_verdict("Review: passed over the implementation without deciding"), None);
        assert_eq!(text_verdict("Review: passedover"), None);
        assert_eq!(text_verdict("Review: blocking issues may exist, still reading"), None);
        assert_eq!(text_verdict("Review: blocked by nothing so far"), None);
        assert_eq!(text_verdict("Review: passed-looking output needs a closer look"), None);
        assert_eq!(text_verdict("Review: passed -looking"), None);
        assert_eq!(text_verdict("Review: passed.looking"), None);
        assert_eq!(text_verdict("Review: passed? Not sure yet"), None);
        assert_eq!(text_verdict("Review: passed\u{2014}all checks ran"), Some(Verdict::Passed));
    }

    #[test]
    fn a_review_verdict_comment_counts() {
        let mut review = comment(None, "All good");
        review.review = Some(Box::new(crate::types::CommentReview { verdict: "block".into(), commit: None, findings: Vec::new(), extra: Default::default() }));
        assert_eq!(comment_verdict(&review), Some(Verdict::Blocking));
    }

    #[test]
    fn a_structured_pass_whose_text_blocks_blocks() {
        let mut review = comment(None, "Review: blocking. The test is missing.");
        review.review = Some(Box::new(crate::types::CommentReview { verdict: "pass".into(), commit: None, findings: Vec::new(), extra: Default::default() }));
        assert_eq!(comment_verdict(&review), Some(Verdict::Blocking));
        review.text = "Checked the migration".into();
        assert_eq!(comment_verdict(&review), Some(Verdict::Passed));
    }

    #[test]
    fn only_the_jobs_own_comments_count_and_blocking_wins() {
        let job = "job-1";
        // Same reporter, same time window: only the job stamp tells them apart.
        let unstamped = comment(None, "Review: passed");
        let other_job = comment(Some("job-2"), "Review: blocking");
        assert_eq!(own_verdict(&[unstamped.clone(), other_job.clone()], job), None);

        let passed = comment(Some(job), "Review: passed");
        assert_eq!(own_verdict(&[unstamped, passed.clone(), other_job], job), Some(Verdict::Passed));
        let blocking = comment(Some(job), "**Review: blocking**");
        assert_eq!(own_verdict(&[passed.clone(), blocking.clone()], job), Some(Verdict::Blocking));
        assert_eq!(own_verdict(&[blocking, passed.clone()], job), Some(Verdict::Blocking));

        let mut deleted = passed;
        deleted.deleted_at = Some("2026-12-12T10:03:00Z".into());
        assert_eq!(own_verdict(&[deleted], job), None);
    }

    /// DEV-1838: only paused jobs right before the ending one, in its thread, are continued.
    #[test]
    fn a_job_continues_the_paused_jobs_of_its_thread_until_another_job_ran() {
        let job = |at: u32, status: &str, thread: Option<&str>, profile: &str| -> Arc<crate::services::agent_log_service::SavedJob> {
            let at = format!("2026-12-22T03:{at:02}:00Z");
            Arc::new(crate::services::agent_log_service::SavedJob {
                header: serde_json::from_value(serde_json::json!({
                    "job_id": format!("job-{}", &at[14..16]), "ticket_id": "TEST-1", "runner": "t3", "created_at": at, "agent_profile": profile,
                }))
                .unwrap(),
                events: Vec::new(),
                status: Some(serde_json::from_value(serde_json::json!({"status": status, "at": at, "agent_session": thread})).unwrap()),
                texts_at: None,
            })
        };
        let paused = |at, thread| job(at, "paused", thread, "review");
        let ending = || job(40, "completed", Some("t1"), "review");
        assert_eq!(continued_jobs(vec![paused(10, Some("t1")), ending(), paused(20, Some("t1"))], "job-40"), ["job-20", "job-10"]);
        assert_eq!(continued_jobs(vec![paused(10, Some("t1")), paused(20, None), ending()], "job-40"), ["job-10"], "paused before its session started");
        let commit_only = job(40, "completed", None, "review");
        assert_eq!(continued_jobs(vec![paused(10, Some("t0")), paused(20, Some("t1")), commit_only], "job-40"), ["job-20"], "a retry that only commits");
        for between in
            [job(20, "completed", Some("t9"), "fix"), job(20, "completed", Some("t1"), "review"), job(20, "paused", Some("t1"), "fix"), paused(20, Some("t2"))]
        {
            assert!(continued_jobs(vec![paused(10, Some("t1")), between.clone(), ending()], "job-40").is_empty(), "{between:?}");
        }
        assert!(continued_jobs(vec![ending(), paused(50, Some("t1"))], "job-40").is_empty(), "a later job");
        assert!(continued_jobs(vec![paused(10, Some("t1"))], "job-40").is_empty(), "no log of the ending job");
    }

    #[test]
    fn the_verdict_tag_joins_the_current_tags_and_blocking_wins() {
        let tags = |list: &[&str]| list.iter().map(|tag| tag.to_string()).collect::<Vec<_>>();
        assert_eq!(tags_with_verdict(&tags(&["bug"]), Verdict::Passed), Some(tags(&["bug", "review-passed"])));
        assert_eq!(tags_with_verdict(&tags(&["review-passed"]), Verdict::Passed), None);
        assert_eq!(tags_with_verdict(&tags(&["review-blocked"]), Verdict::Passed), None);
        assert_eq!(tags_with_verdict(&tags(&["review-passed"]), Verdict::Blocking), Some(tags(&["review-passed", "review-blocked"])));
        assert_eq!(tags_with_verdict(&tags(&["Review-Blocked"]), Verdict::Blocking), None);
    }

    /// A `t3` job's agent gets no LOTAR_* variables: its T3 Code thread names
    /// the job, and only that thread's comments are the job's.
    #[test]
    fn a_t3_reviews_own_comment_counts_and_an_outside_one_does_not() {
        crate::task_hooks::install_hooks();
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: TRV\n").unwrap();
        let mut storage = Storage::new(&tasks_dir);
        let created =
            TaskService::create(&mut storage, crate::api_types::TaskCreate { title: "T3 review".into(), project: Some("TRV".into()), ..Default::default() })
                .unwrap();
        let job = "dev1356-t3-review";
        let mut state = super::super::tests::unit_job_state(job);
        state.record.ticket_id = created.id.clone();
        state.record.tasks_dir = tasks_dir.clone();
        state.record.runner = "t3".into();
        state.record.session_id = Some("lotar-dev1356-t3".into());
        {
            let mut registry = JOB_REGISTRY.lock().unwrap();
            registry.jobs.insert(job.into(), state);
            registry.active_by_ticket.insert(created.id.clone(), job.into());
        }
        let session = serde_json::json!({
            "name": "lotar-dev1356-t3", "agent": "t3", "cwd": dir.path(), "agent_session": "thread-dev1356",
            "created": "2026-12-12T08:00:00Z", "last_used": "2026-12-12T09:00:00Z", "state": "running",
        });
        crate::services::agent_runner::registry().save(&serde_json::from_value(session).unwrap()).unwrap();
        // The registry is the user's own: the record goes again, also when an assertion fails.
        struct Forget;
        impl Drop for Forget {
            fn drop(&mut self) {
                let _ = crate::services::agent_runner::registry().remove("lotar-dev1356-t3");
            }
        }
        let _forget = Forget;

        let post = |storage: &mut Storage, thread: Option<&str>, text: &str| {
            let vars = thread.map(|thread| ("T3CODE_THREAD_ID".to_string(), thread.to_string())).into_iter().collect();
            let _caller = crate::job_env::act_in_caller_job(vars);
            TaskService::add_comment(storage, &created.id, text).unwrap()
        };
        post(&mut storage, Some("thread-other"), "Review: blocking");
        post(&mut storage, None, "Review: blocking");
        let task = post(&mut storage, Some("thread-dev1356"), "Review: passed");
        let jobs: Vec<Option<&str>> = task.comments.iter().map(|comment| comment.job.as_deref()).collect();
        assert_eq!(jobs, vec![None, None, Some(job)]);
        assert_eq!(own_verdict(&task.comments, job), Some(Verdict::Passed));
    }

    /// DEV-1837: a lock that never frees ends the tries with the log line that
    /// names the refusal, and the ticket stays as it was.
    #[test]
    fn a_lock_that_stays_busy_ends_with_the_refusal() {
        crate::task_hooks::install_hooks();
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: BSY\n").unwrap();
        let mut storage = Storage::new(&tasks_dir);
        let create = crate::api_types::TaskCreate { title: "Busy".into(), project: Some("BSY".into()), ..Default::default() };
        let id = TaskService::create(&mut storage, create).unwrap().id;
        let job = "dev1837-review";
        {
            let vars = [("LOTAR_AGENT_JOB_ID", job), ("LOTAR_TICKET_ID", id.as_str())];
            let _caller = crate::job_env::act_in_caller_job(vars.map(|(name, value)| (name.to_string(), value.to_string())).into());
            TaskService::add_comment(&mut storage, &id, "Review: passed").unwrap();
        }

        let sprints = crate::storage::sprint::Sprint::dir(&tasks_dir);
        std::fs::create_dir_all(&sprints).unwrap();
        // Not acquire_storage_lock: another process holds this one.
        let lock = std::fs::File::options().write(true).create(true).truncate(false).open(sprints.join(".sprints.lock")).unwrap();
        fs2::FileExt::lock_exclusive(&lock).unwrap();
        let note = tag_verdict(job, &id, &tasks_dir, Some("review"), None, true).unwrap();
        drop(lock);
        assert!(note.starts_with(&format!("The review's own comment gives its verdict, but tagging {id} review-passed failed: ")), "{note}");
        assert!(note.contains(".sprints.lock is still busy after") && note.ends_with("mutation was not run"), "{note}");
        assert!(TaskService::get(&storage, &id, None).unwrap().tags.is_empty());
    }
}
