//! Builds the job prompt: instructions, ticket history, comments, epic context, handoff text.

use super::*;

/// The request with its `${{ticket.*}}` filled in from the ticket: a rule's
/// prompt keeps them until the job starts, so they show the ticket as it is
/// then, not as it was when the job was queued (DEV-843).
pub(super) fn ticket_prompt(task: &crate::api_types::TaskDTO, request: &str) -> String {
    crate::automation::template::TemplateContext::from_task(task).expand_ticket_only(request).trim().to_string()
}

/// What a job's prompt is built from besides the ticket and the request.
pub(super) struct PromptInputs<'a> {
    pub(super) tasks_dir: &'a std::path::Path,
    pub(super) config: &'a ResolvedConfig,
    pub(super) profile: &'a AgentProfileDetail,
    pub(super) runner_kind: AgentRunnerKind,
    pub(super) agent: Option<&'a str>,
    pub(super) job_id: &'a str,
    pub(super) is_merge_job: bool,
}

impl PromptInputs<'_> {
    /// The prompt and the request text with its `${{ticket.*}}` filled from
    /// the ticket as it is now (DEV-843).
    pub(super) fn build(&self, task: &crate::api_types::TaskDTO, request: &str) -> LoTaRResult<(JobPrompt, String)> {
        let Self { tasks_dir, config, profile, runner_kind, agent, job_id, is_merge_job } = *self;
        let ticket_id = task.id.as_str();
        let user_prompt = ticket_prompt(task, request);
        let context = AgentContextService::load(tasks_dir, config, ticket_id)?;
        let template = instruction_template(tasks_dir, config, task, job_id, runner_kind, agent);
        let instructions = resolve_agent_instructions(tasks_dir, config, profile)?.map(|text| template.expand(&text));
        let read_only = profile.permissions == Some(crate::config::types::AgentPermissions::ReadOnly);
        let lotar_mcp = profile.mcp.as_ref().is_some_and(|mcp| mcp.lotar) && crate::services::agent_runner::takes_mcp_servers(runner_kind);
        let mut notes = job_notes(tasks_dir, config, ticket_id, is_merge_job, read_only, lotar_mcp);
        if runner_kind == AgentRunnerKind::T3 {
            let reporter = job_reporter(profile, runner_kind);
            notes.push_str(&t3_thread_notes(tasks_dir, config, ticket_id, is_merge_job, reporter.as_deref()));
        }
        let earlier = harness_agent(runner_kind).and_then(|_| earlier_sessions_text(tasks_dir, ticket_id, agent));
        let history = PromptHistory { full: profile.full_history.unwrap_or(false), entries: profile.context_entries.unwrap_or(DEFAULT_CONTEXT_ENTRIES) };
        let storage = Storage::new(tasks_dir);
        let epic = cross_repo_epic_text(tasks_dir, task).or_else(|| epic_text(task, |id| TaskService::get(&storage, id, None).ok()));
        let parts = PromptParts { earlier_sessions: earlier.as_deref(), instructions: instructions.as_deref(), job_notes: Some(&notes), epic: epic.as_deref() };
        let mut prompt = build_prompt(task, &user_prompt, context.as_ref(), history, parts);
        prompt.instructions_source = run_inputs::instructions_source(tasks_dir, config, profile);
        Ok((prompt, user_prompt))
    }
}

pub(super) fn non_blank(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|value| !value.is_empty()).map(str::to_string)
}

/// The instructions for a job: the base text (`agent.instructions`, or the
/// built-in default when unset) followed by the profile's own instructions.
pub(super) fn resolve_agent_instructions(tasks_dir: &std::path::Path, config: &ResolvedConfig, profile: &AgentProfileDetail) -> LoTaRResult<Option<String>> {
    let base = match config.agent_instructions.as_ref() {
        Some(configured) => read_instructions(tasks_dir, configured)?,
        None => Some(DEFAULT_AGENT_INSTRUCTIONS.trim().to_string()),
    };
    let role = match profile.instructions.as_ref() {
        Some(configured) => read_instructions(tasks_dir, configured)?,
        None => None,
    };
    Ok(match (base, role) {
        (Some(base), Some(role)) => Some(format!("{base}\n\n## Instructions for this agent\n\n{role}")),
        (base, role) => base.or(role),
    })
}

pub(super) fn read_instructions(tasks_dir: &std::path::Path, configured: &AgentInstructionsConfig) -> LoTaRResult<Option<String>> {
    let text = match configured {
        AgentInstructionsConfig::Inline(raw) => raw.clone(),
        AgentInstructionsConfig::File { file } => {
            let path = resolve_agent_instructions_path(tasks_dir, file)?;
            fs::read_to_string(&path)
                .map_err(|err| LoTaRError::ValidationError(format!("Failed to read agent.instructions file '{}': {}", path.display(), err)))?
        }
    };
    Ok(non_blank(Some(&text)))
}

/// Variables for `${{...}}` templates in agent instructions: the automation
/// ones (`ticket.*`, `agent.*`) plus `ticket.project`, `lotar.bin` (the CLI
/// to call) and `workspace.root` (the main checkout). Instructions carry
/// literal values because some agent CLIs refuse commands with `$VARIABLES`.
pub(super) fn instruction_template(
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
    task: &crate::api_types::TaskDTO,
    job_id: &str,
    runner_kind: AgentRunnerKind,
    agent: Option<&str>,
) -> crate::automation::template::TemplateContext {
    let repo_root = resolve_repo_root(tasks_dir);
    let branch = config.agent_worktree.enabled.then(|| build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(&task.id)));
    let worktree_path = branch.as_ref().and_then(|_| {
        let root = repo_root.as_ref()?;
        resolve_worktree_root(root, config.agent_worktree.dir.as_deref()).ok().map(|dir| dir.join(sanitize_worktree_token(&task.id)))
    });
    let job = AutomationJobContext {
        job_id: job_id.to_string(),
        runner: runner_kind.as_str().to_string(),
        agent: agent.map(str::to_string),
        worktree_path: worktree_path.map(|path| path.to_string_lossy().to_string()),
        worktree_branch: branch,
        usage: None,
        assignee_at_start: None,
        error: None,
        provider: None,
        pause: None,
    };
    let workspace_root = repo_root.unwrap_or_else(|| tasks_dir.parent().unwrap_or(tasks_dir).to_path_buf());
    let lotar_bin = current_lotar_binary().map(|bin| bin.to_string_lossy().to_string()).unwrap_or_else(|| "lotar".to_string());
    let project = task.id.rsplit_once('-').map(|(project, _)| project).unwrap_or_default();
    crate::automation::template::TemplateContext::from_task(task)
        .with_job(Some(&job))
        .with_var("ticket.project", project)
        .with_var("lotar.bin", &lotar_bin)
        .with_var("workspace.root", &workspace_root.to_string_lossy())
}

/// What LoTaR knows about how this job runs and ends, so the agent neither
/// leaves work uncommitted in a worktree nor fights automation over the
/// ticket's status.
pub(super) fn job_notes(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str, is_merge_job: bool, read_only: bool, lotar_mcp: bool) -> String {
    if read_only {
        return "- This job is read-only: you can read files and search, but not edit files or run commands \
that change anything, including lotar. Don't try to update the ticket. Put your complete result in your \
final answer; LoTaR saves it as the job summary.\n"
            .to_string();
    }
    let mut notes = String::new();
    if lotar_mcp {
        notes.push_str(&format!(
            "- LoTaR's MCP server `lotar` is connected for this ticket. Prefer its tools ({}) to read and update the ticket.\n",
            crate::services::agent_runner::LOTAR_MCP_JOB_TOOLS.join(", ")
        ));
    }
    if let Some(bin) = current_lotar_binary() {
        notes.push_str(&format!("- Run the LoTaR CLI as `{}` (the build that started this job).\n", bin.display()));
    }
    if config.agent_worktree.enabled {
        let branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
        notes.push_str(&format!(
            "- You work in a git worktree on branch `{branch}`, separate from the main checkout. Commit your work to it \
before you finish; if git refuses (a sandbox), leave the changes: LoTaR commits them when the job ends. Don't switch branches.\n"
        ));
        if is_merge_job {
            notes.push_str(&format!(
                "- This is a merge job: it succeeds only if the branch ends up in the main checkout's current branch. \
If git refuses to fast-forward the main checkout (a sandbox), leave it: LoTaR fast-forwards it when the job ends, if the branch \
is rebased onto it. If you land the work another way (for example conflicts resolved in the main checkout), start each of those \
commits' messages with `{ticket_id}`, so LoTaR counts the branch as landed. Not landed (for example a check fails on the work): \
hand the ticket back as under \"Clarifications, blockers and feedback\"; LoTaR leaves the branch unmerged.\n"
            ));
        }
    } else {
        notes.push_str("- You work in the main checkout. Leave your changes uncommitted unless the ticket or your instructions ask for a commit.\n");
    }
    if AutomationService::handles_job_end(tasks_dir, ticket_id) {
        notes.push_str(
            "- When this job ends, LoTaR's automation rules move this ticket to the next step as if you finished. \
Finished: leave status and assignee, and comment what you did. Not finished (blocked, a failure you can't fix, a decision needed): \
hand the ticket back as under \"Clarifications, blockers and feedback\", so it doesn't move on.\n",
        );
    } else {
        notes.push_str(
            "- No automation rule updates this ticket when the job ends. When you finish, set a configured status that fits \
(for example a review status) and comment what you did.\n",
        );
    }
    notes
}

pub(super) fn resolve_agent_instructions_path(tasks_dir: &std::path::Path, raw: &str) -> LoTaRResult<std::path::PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LoTaRError::ValidationError("agent.instructions file path cannot be empty".to_string()));
    }

    let configured = std::path::Path::new(trimmed);
    if configured.is_absolute() {
        return Ok(configured.to_path_buf());
    }

    if configured.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
        return Err(LoTaRError::ValidationError("agent.instructions file path cannot contain '..'".to_string()));
    }

    Ok(tasks_dir.join(configured))
}

/// The ticket's other agent sessions in this repository, for a job's prompt (DEV-503): the agent of another phase
/// (another profile, often another CLI) can read what they did, which the recent context only sums up.
pub(super) fn earlier_sessions_text(tasks_dir: &std::path::Path, ticket_id: &str, agent_profile: Option<&str>) -> Option<String> {
    let project = crate::services::agent_runner::session_project(tasks_dir);
    let current = session_name(&project, ticket_id, agent_profile);
    let sessions = crate::services::agent_runner::earlier_sessions(&project, ticket_id, &current);
    if sessions.is_empty() {
        return None;
    }
    let mut text = String::from(
        "Each file is a harnessmux event log, one JSON object per line: `message` events are that agent's replies, \
`tool.started` its tool calls, `turn.started` the prompts it got. Read one when the recent context leaves out \
something you need.\n",
    );
    for (record, events) in sessions {
        text.push_str(&format!("- {} ({} agent, last used {}): {}\n", record.name, record.agent, record.last_used, events.display()));
    }
    Some(text)
}

/// How much of the ticket's history a job's prompt carries (DEV-620).
#[derive(Clone, Copy)]
pub(super) struct PromptHistory {
    /// As before DEV-620: every stored recent-context entry, uncut, and no comments.
    pub(super) full: bool,
    /// The newest recent-context entries the prompt carries.
    pub(super) entries: usize,
}

/// The previous job's prompt and reply: its comments carry the rest.
pub(super) const DEFAULT_CONTEXT_ENTRIES: usize = 2;
/// Where a comment or recent-context entry in the prompt is cut.
pub(super) const PROMPT_EXCERPT_CHARS: usize = 1500;

pub(super) fn excerpt(text: &str) -> String {
    let text = text.trim();
    let mut out: String = text.chars().take(PROMPT_EXCERPT_CHARS).collect();
    if text.chars().count() > PROMPT_EXCERPT_CHARS {
        out.push_str(" …");
    }
    out
}

/// The comments a job's prompt carries (DEV-620), oldest first: the open
/// question (the newest comment before the ticket was last handed to a
/// person, not by that person, or the newest with a question), the answer
/// to it, and the newest fix and review comments. A comment's phase is the
/// profile the ticket was last assigned to when it was written (a person
/// working on it continues that profile's phase): `@review…` is a review,
/// `@merge…` neither, any other profile a fix. Automation's comments are
/// never the newest fix or review comment, but can be the open question.
pub(super) fn prompt_comments(task: &crate::api_types::TaskDTO) -> Vec<(&'static str, &crate::types::TaskComment)> {
    // Deleted comments are left out (DEV-809): a withdrawn question asks nothing.
    let comments: Vec<&crate::types::TaskComment> = crate::types::live_comments(&task.comments).map(|(_, comment)| comment).collect();
    let assignments: Vec<(&str, &str)> = task
        .history
        .iter()
        .flat_map(|entry| {
            entry.changes.iter().filter(|change| change.field == "assignee").map(|change| (entry.at.as_str(), change.new.as_deref().unwrap_or("").trim()))
        })
        .collect();
    let is_person = |name: &str| !name.is_empty() && !name.starts_with('@');
    let phase_at = |date: &str| {
        let profile = assignments.iter().take_while(|(at, _)| *at <= date).filter(|(_, name)| name.starts_with('@')).last();
        profile.map(|(_, name)| name.to_ascii_lowercase()).unwrap_or_default()
    };

    let handed_back = assignments.iter().rev().find(|(_, name)| is_person(name));
    let before_hand_back = handed_back
        .and_then(|(at, name)| comments.iter().rposition(|comment| comment.date.as_str() <= *at && comment.author.as_deref().map(str::trim) != Some(*name)));
    let with_question = comments.iter().rposition(|comment| comment.question.is_some());
    let question = before_hand_back.max(with_question);
    let answer = question.and_then(|index| {
        // The person the question's phase handed the ticket to: the hand-back can be logged just before the comment.
        let date = comments[index].date.as_str();
        let phase_start = assignments.iter().rposition(|(at, name)| *at <= date && name.starts_with('@')).unwrap_or(0);
        let asked = assignments.iter().skip(phase_start).find(|(_, name)| is_person(name)).map(|(_, name)| *name);
        comments
            .iter()
            .enumerate()
            .skip(index + 1)
            .find_map(|(i, comment)| (comment.answer.is_some() || (asked.is_some() && comment.author.as_deref().map(str::trim) == asked)).then_some(i))
    });
    let newest_in = |review: bool| {
        let in_phase = |comment: &crate::types::TaskComment| {
            let phase = phase_at(&comment.date);
            let is_review = comment.review.is_some() || phase.starts_with("@review");
            !phase.is_empty() && !phase.starts_with("@merge") && is_review == review && comment.author.as_deref() != Some("automation")
        };
        comments.iter().enumerate().rev().find(|(i, comment)| Some(*i) != question && in_phase(comment)).map(|(i, _)| i)
    };

    let mut picked: Vec<(usize, &'static str)> = Vec::new();
    let question_label = if answer.is_some() { "Question" } else { "Open question" };
    for (index, label) in [(question, question_label), (answer, "Answer"), (newest_in(false), "Newest fix comment"), (newest_in(true), "Newest review comment")]
    {
        if let Some(index) = index
            && !picked.iter().any(|(i, _)| *i == index)
        {
            picked.push((index, label));
        }
    }
    picked.sort_by_key(|(index, _)| *index);
    picked.into_iter().map(|(index, label)| (label, comments[index])).collect()
}

/// Where the epic's description in a child's prompt is cut (DEV-1062).
pub(super) const EPIC_DESCRIPTION_CHARS: usize = 2000;
/// The most siblings a child's prompt lists (DEV-1062); `lotar show` lists the rest.
pub(super) const EPIC_SIBLINGS: usize = 30;

/// The epic a child ticket belongs to, for its job's prompt (DEV-1062): the
/// parent's title, status and description (cut at
/// [`EPIC_DESCRIPTION_CHARS`]) and the other children's IDs, titles and
/// status, so the agent sees the whole goal and what the others do. `lookup`
/// reads a ticket; a parent or sibling it can't read keeps only its ID.
/// `None` for a ticket without a parent.
pub(super) fn epic_text(task: &crate::api_types::TaskDTO, lookup: impl Fn(&str) -> Option<crate::api_types::TaskDTO>) -> Option<String> {
    let parent_id = task.relationships.parent.as_deref().map(str::trim).filter(|id| !id.is_empty())?;
    let Some(parent) = lookup(parent_id) else {
        return Some(format!("- {parent_id}: not found in this tasks root; only its ID is known.\n"));
    };
    let mut out = format!("- ID: {}\n- Title: {}\n- Status: {}\n", parent.id, parent.title, parent.status);
    if let Some(desc) = parent.description.as_deref().map(str::trim).filter(|desc| !desc.is_empty()) {
        let cut = desc.chars().count() > EPIC_DESCRIPTION_CHARS;
        out.push_str("- Description");
        if cut {
            out.push_str(&format!(" (cut at {EPIC_DESCRIPTION_CHARS} characters; in full: `lotar show {}`)", parent.id));
        }
        out.push_str(":\n");
        out.push_str(&desc.chars().take(EPIC_DESCRIPTION_CHARS).collect::<String>());
        if cut {
            out.push_str(" …");
        }
        out.push('\n');
    }
    let siblings: Vec<&String> = parent.relationships.children.iter().filter(|id| id.trim() != task.id).collect();
    if !siblings.is_empty() {
        out.push_str("- Other children:\n");
        for id in siblings.iter().take(EPIC_SIBLINGS) {
            match lookup(id) {
                Some(sibling) => out.push_str(&format!("  - {}: {} ({})\n", sibling.id, sibling.title, sibling.status)),
                None => out.push_str(&format!("  - {id}: not found\n")),
            }
        }
        if siblings.len() > EPIC_SIBLINGS {
            out.push_str(&format!("  - and {} more: `lotar show {}`\n", siblings.len() - EPIC_SIBLINGS, parent.id));
        }
    }
    Some(out)
}

/// [`epic_text`] for a parent in another repository (`repo:ID`, DEV-1063):
/// its title and status, read with [`crate::services::external_tasks::resolve`],
/// or why it can't be read. `None` when the parent is local or unset.
pub(super) fn cross_repo_epic_text(tasks_dir: &std::path::Path, task: &crate::api_types::TaskDTO) -> Option<String> {
    use crate::services::external_tasks;
    let parent = task.relationships.parent.as_deref().filter(|parent| external_tasks::parse(parent).is_some())?;
    Some(match external_tasks::resolve(tasks_dir, parent) {
        Ok(epic) => format!(
            "- ID: {}\n- Title: {}\n- Status: {}\n- In another repository; its description and children: `lotar show {}` there\n",
            epic.reference, epic.title, epic.status, epic.reference
        ),
        Err(reason) => format!("- {}: can't be read ({reason}); only its ID is known.\n", parent.trim()),
    })
}

/// The parts of a job's prompt that don't come from the ticket itself.
#[derive(Default, Clone, Copy)]
pub(super) struct PromptParts<'a> {
    pub(super) earlier_sessions: Option<&'a str>,
    pub(super) instructions: Option<&'a str>,
    pub(super) job_notes: Option<&'a str>,
    /// [`epic_text`]: the ticket's parent and siblings.
    pub(super) epic: Option<&'a str>,
}

pub(super) fn build_prompt(
    task: &crate::api_types::TaskDTO,
    user_prompt: &str,
    context: Option<&crate::services::agent_context_service::AgentContextFile>,
    history: PromptHistory,
    parts: PromptParts<'_>,
) -> JobPrompt {
    let PromptParts { earlier_sessions, instructions, job_notes, epic } = parts;
    let mut out = JobPrompt::default();
    if let Some(instructions) = instructions {
        let trimmed = instructions.trim();
        if !trimmed.is_empty() {
            out.section("Agent instructions");
            out.push_str("Agent instructions:\n");
            out.push_str(trimmed);
            out.push_str("\n\n");
        }
    }
    if let Some(notes) = job_notes.map(str::trim).filter(|notes| !notes.is_empty()) {
        out.section("This job");
        out.push_str("This job:\n");
        out.push_str(notes);
        out.push_str("\n\n");
    }
    out.section("Ticket context");
    out.push_str("Ticket context:\n");
    out.push_str(&format!("- ID: {}\n", task.id));
    // Every turn's prompt carries it, so a T3 Code thread links back to the ticket (DEV-849).
    if let Some(url) = task.url.as_deref() {
        out.push_str(&format!("- Link: {url}\n"));
    }
    out.push_str(&format!("- Title: {}\n", task.title));
    out.push_str(&format!("- Status: {}\n", task.status));
    out.push_str(&format!("- Priority: {}\n", task.priority));
    out.push_str(&format!("- Type: {}\n", task.task_type));
    if !task.tags.is_empty() {
        out.push_str(&format!("- Tags: {}\n", task.tags.join(", ")));
    }
    if let Some(desc) = task.description.as_deref()
        && !desc.trim().is_empty()
    {
        out.push_str("- Description:\n");
        out.push_str(desc);
        out.push('\n');
    }

    if !task.relationships.is_empty() {
        out.push('\n');
        out.section("Relationships");
        out.push_str("Relationships:\n");
        if !task.relationships.depends_on.is_empty() {
            out.push_str(&format!("- Depends on: {}\n", task.relationships.depends_on.join(", ")));
        }
        if !task.relationships.blocks.is_empty() {
            out.push_str(&format!("- Blocks: {}\n", task.relationships.blocks.join(", ")));
        }
        if !task.relationships.related.is_empty() {
            out.push_str(&format!("- Related: {}\n", task.relationships.related.join(", ")));
        }
        if let Some(parent) = task.relationships.parent.as_ref() {
            out.push_str(&format!("- Parent: {}\n", parent));
        }
        if !task.relationships.children.is_empty() {
            out.push_str(&format!("- Children: {}\n", task.relationships.children.join(", ")));
        }
        if !task.relationships.fixes.is_empty() {
            out.push_str(&format!("- Fixes: {}\n", task.relationships.fixes.join(", ")));
        }
        if let Some(duplicate_of) = task.relationships.duplicate_of.as_ref() {
            out.push_str(&format!("- Duplicate of: {}\n", duplicate_of));
        }
    }

    if let Some(epic) = epic {
        out.push('\n');
        out.section("Epic");
        out.push_str("Epic (this ticket's parent; its goal is the whole work, the other children do the rest of it):\n");
        out.push_str(epic);
    }

    let live_count = crate::types::live_comments(&task.comments).count();
    if !history.full && live_count > 0 {
        let picked = prompt_comments(task);
        let shown = if picked.is_empty() {
            ". ".to_string()
        } else {
            format!("; below the open question and the newest fix and review comments, each cut at {PROMPT_EXCERPT_CHARS} characters. ")
        };
        out.push('\n');
        out.section("Comments");
        out.push_str(&format!(
            "Comments ({} on the ticket{shown}All of them, each cut to one line: `lotar show {id} --brief`; one in full: `lotar show {id} --comment <N>`; the history: `lotar task timeline {id}`){}\n",
            live_count,
            if picked.is_empty() { "" } else { ":" },
            id = task.id
        ));
        for (label, comment) in picked {
            let author = comment.author.as_deref().unwrap_or("unknown");
            out.push_str(&format!("- {label}, by {author}, {}:\n{}\n", comment.date, excerpt(&comment.text)));
        }
    }

    if let Some(ctx) = context
        && !ctx.messages.is_empty()
    {
        if history.full {
            out.push('\n');
            out.section("Recent context");
            out.push_str("Recent context:\n");
            for msg in &ctx.messages {
                out.push_str(&format!("- {}: {}\n", msg.role, msg.content));
            }
        } else if history.entries > 0 {
            let start = ctx.messages.len().saturating_sub(history.entries);
            out.push('\n');
            out.section("Recent context");
            out.push_str(&format!(
                "Recent context (the newest {} of {} prompts and replies, each cut at {PROMPT_EXCERPT_CHARS} characters):\n",
                ctx.messages.len() - start,
                ctx.messages.len()
            ));
            for msg in &ctx.messages[start..] {
                out.push_str(&format!("- {}: {}\n", msg.role, excerpt(&msg.content)));
            }
        }
    }
    if let Some(sessions) = earlier_sessions {
        out.push('\n');
        out.section("Earlier agent sessions on this ticket");
        out.push_str("Earlier agent sessions on this ticket:\n");
        out.push_str(sessions);
    }

    out.push('\n');
    out.section("User request");
    out.push_str("User request:\n");
    out.push_str(user_prompt.trim());
    out.push('\n');

    out
}

/// A T3 Code thread runs on the T3 server and doesn't get the job's
/// environment (`LOTAR_TASKS_DIR`), so its lotar commands name the tasks
/// folder; in a worktree they would otherwise change the worktree's copy.
/// Threads of jobs before DEV-652 ran in worktrees T3 Code made, on
/// branches of their own (DEV-583), so the notes name those of the ticket
/// that hold uncommitted work. They stay there after a job carried them
/// over or dropped them, so the note leaves them to a job that takes the
/// work over; a merge job doesn't get it (DEV-608).
pub(super) fn t3_thread_notes(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str, is_merge_job: bool, reporter: Option<&str>) -> String {
    let dir = fs::canonicalize(tasks_dir).unwrap_or_else(|_| tasks_dir.to_path_buf());
    let mut notes = format!(
        "- A T3 Code thread doesn't get LoTaR's environment: add `--tasks-dir \"{}\"` to every lotar command, \
so it changes the ticket in the main checkout, not a worktree copy.\n",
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

/// How long a `session: continue` job resumes its session after the
/// session's last turn ended, unless its profile says otherwise: under the
/// agent's one-hour prompt cache (DEV-603).
pub(super) const DEFAULT_CONTINUE_WITHIN_MINUTES: u64 = 55;

/// How long ago a session's `last_used` was; `None` when it doesn't parse.
pub(super) fn idle_since(last_used: &str) -> Option<SignedDuration> {
    let at = time::parse_rfc3339(last_used).ok()?;
    Some(Timestamp::now().duration_since(at).max(SignedDuration::ZERO))
}

/// What a job that starts a new session instead of resuming an idle one
/// (DEV-603) or one that can't be resumed (DEV-757) tells its agent: the
/// session it didn't continue and `why`, the ticket's branch and newest
/// commit, and the ticket's newest comments, where the earlier rounds'
/// handoffs and reviews are. `events` is that session's event log, kept
/// when the new session takes its name (DEV-611).
pub(super) fn handoff_text(
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    ticket_ref: &str,
    record: &harnessmux::SessionRecord,
    events: &std::path::Path,
    why: &str,
) -> String {
    const COMMENTS: usize = 3;
    const COMMENT_CHARS: usize = 1500;
    let mut out = format!(
        "\nHandoff:\nThis job would have continued the session {} ({} agent, last used {}), but {why}, so it starts a new one. Pick up from the earlier rounds below.\n",
        record.name, record.agent, record.last_used
    );
    if events.is_file() {
        out.push_str(&format!(
            "- Its event log, one JSON object per line (`message` events are the agent's replies, `tool.started` its tool calls): {}\n",
            events.display()
        ));
    }
    if record.agent == AgentRunnerKind::T3.as_str()
        && let Some(thread) = record.agent_session.as_deref()
    {
        out.push_str(&format!("- Its T3 Code thread: {thread}\n"));
    }
    let branch = ticket_ref.trim_start_matches("refs/heads/");
    let newest = resolve_repo_root(tasks_dir).and_then(|root| {
        let output = git_command(&root).args(["log", "-1", "--format=%h %s", ticket_ref, "--"]).current_dir(&root).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|line| !line.is_empty())
    });
    if let Some(newest) = newest {
        out.push_str(&format!("- Branch {branch}, newest commit {newest}\n"));
    }
    let comments =
        Storage::try_open(tasks_dir).and_then(|storage| TaskService::get(&storage, ticket_id, None).ok()).map(|task| task.comments).unwrap_or_default();
    let comments: Vec<_> = comments.into_iter().filter(|comment| !comment.is_deleted()).collect();
    let start = comments.len().saturating_sub(COMMENTS);
    for comment in comments.iter().skip(start) {
        let mut text: String = comment.text.trim().chars().take(COMMENT_CHARS).collect();
        if comment.text.trim().chars().count() > COMMENT_CHARS {
            text.push_str(" …");
        }
        let author = comment.author.as_deref().unwrap_or("unknown");
        out.push_str(&format!("- Comment by {author}, {}:\n{}\n", comment.date, text));
    }
    out
}
