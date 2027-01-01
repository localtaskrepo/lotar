use clap::{CommandFactory, Parser};
use std::env;

use lotar::cli::handlers::assignee::{AssigneeArgs, AssigneeHandler};
use lotar::cli::handlers::comment::{CommentArgs, CommentHandler};
use lotar::cli::handlers::duedate::{DueDateArgs, DueDateHandler};
use lotar::cli::handlers::priority::{PriorityArgs, PriorityHandler};
use lotar::cli::handlers::status::{StatusArgs, StatusHandler};
use lotar::cli::handlers::{
    AddHandler, AgentHandler, AutomationHandler, CommandHandler, CompletionsHandler, ConfigHandler, GitHandler, ScanHandler, ServeHandler, SprintHandler,
    StatsHandler, SyncHandler, TaskHandler,
};
use lotar::cli::preprocess::normalize_args;
use lotar::cli::subcommand_help::{self, HelpRequest};
use lotar::cli::{Cli, Commands, ConfigAction, SyncCommandAction, TaskAction};
use lotar::services::agent_job_service::{AgentJobService, AgentOrchestratorMode};
use lotar::services::sync_service::SyncDirection;
use lotar::workspace::TasksDirectoryResolver;
use lotar::{help, output};

fn main() {
    // Automation and agent jobs react to task changes through these (DEV-634).
    lotar::install_hooks();
    lotar::web_server::set_embedded_assets(lotar_web_assets::get);
    lotar::help::set_help_docs(lotar_web_assets::help_docs());
    let args: Vec<String> = env::args().collect();

    // No arguments: print usage/help to stderr and exit with failure (tests expect "Usage")
    if args.len() == 1 {
        let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
        renderer.emit_raw_stderr("Usage: lotar <COMMAND> [ARGS]\nTry 'lotar help' for available commands.");
        std::process::exit(1);
    }

    // `help`, `version` and their flags are only requests where a command
    // goes (DEV-281): a title, tag, message or search term that happens to
    // be "help" or "version" is data. `--help`/`-h` still work after the
    // command, as long as they come before `--`.
    let command_idx = lotar::cli::preprocess::command_index(&args);
    let command_word = command_idx.map(|idx| args[idx].as_str());
    if matches!(command_word, Some("version" | "--version" | "-V")) {
        let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
        renderer.emit_raw_stdout(format_args!("{}", lotar::version_line(lotar::VERSION)));
        return;
    }
    if let Some(idx) = command_idx
        && args[idx] == "help"
    {
        show_help(subcommand_help::for_topic(&args[idx + 1..]));
        return;
    }
    let before_separator = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let has_flag = |flag: &str| args[1..before_separator].iter().any(|arg| arg == flag);
    let full_help = has_flag("--help");
    if full_help || has_flag("-h") {
        show_help(command_idx.map_or(HelpRequest::Overview, |idx| subcommand_help::for_flag(&args[idx], &args[idx + 1..], full_help)));
        return;
    }
    if let Some(request) = command_idx.and_then(|idx| subcommand_help::for_help_word(&args[idx], &args[idx + 1..])) {
        show_help(request);
        return;
    }
    // Group commands without a subcommand show their overview page.
    if let Some(idx) = command_idx
        && idx + 1 == args.len()
        && matches!(args[idx].as_str(), "stats" | "agent" | "automation" | "sync")
    {
        show_command_help(&args[idx]);
        return;
    }

    // Normalize arguments (serve command uses additional syntactic sugar)
    let normalized_args = match normalize_args(&args) {
        Ok(v) => v,
        Err(message) => {
            let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
            renderer.emit_error(&message);
            std::process::exit(1);
        }
    };

    // Parse with Clap
    let removed_hint = lotar::cli::preprocess::removed_flag_hint(&normalized_args);
    let cli = match Cli::try_parse_from(&normalized_args) {
        Ok(cli) => cli,
        Err(mut e) => {
            lotar::cli::command_tip::name_working_command(&mut e, &args);
            let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
            renderer.emit_raw_stderr(e.to_string());
            if e.kind() == clap::error::ErrorKind::UnknownArgument
                && let Some(hint) = removed_hint
            {
                renderer.emit_raw_stderr(hint);
            }
            if let Some(hint) = lotar::cli::dash_text::dash_text_hint(&args) {
                renderer.emit_raw_stderr(hint);
            }
            std::process::exit(1);
        }
    };

    if let Err(err) = lotar::config::resolution::configure_cli_overrides(&cli.config_overrides) {
        let early_level = if cli.verbose { output::LogLevel::Info } else { cli.log_level };
        let renderer = output::OutputRenderer::new(cli.format, early_level);
        renderer.emit_error(format_args!("Invalid --config override: {}", err));
        std::process::exit(1);
    }

    // Else a blank name counts as no project in some commands and as a new one in others (DEV-2029).
    if cli.project.as_deref().is_some_and(|project| project.trim().is_empty()) {
        let early_level = if cli.verbose { output::LogLevel::Info } else { cli.log_level };
        output::OutputRenderer::new(cli.format, early_level).emit_error("Project name cannot be empty");
        std::process::exit(1);
    }

    // Archived tasks are read-only unless the command was forced (DEV-4).
    let _archived_writes = lotar::storage::operations::allow_archived_writes(cli.force_archived);

    // Nobody sends a refused command again, so it waits longer for a busy
    // storage lock than the processes that serve others (DEV-1614).
    if !cli.command.serves_others() {
        lotar::storage::safety::wait_as_command();
        // What automation rules change meanwhile is printed at the end (DEV-1779).
        lotar::rule_changes::start();
    }

    // Resolve tasks directory
    let verify_command = matches!(cli.command, Commands::Verify(_));
    let missing = cli.command.missing_tasks_dir();
    let (tasks_dir, format) = (cli.tasks_dir.clone(), cli.format.clone());
    let resolver = std::cell::LazyCell::new(move || match TasksDirectoryResolver::resolve_for(tasks_dir.as_deref(), missing) {
        Ok(resolver) => {
            lotar::utils::task_intel::set_workspace_root(&resolver.path);
            resolver
        }
        Err(error) => {
            let holder = TasksDirectoryResolver::without_refused_path(tasks_dir.as_deref())
                .ok()
                .zip(Cli::command().try_get_matches_from(normalized_args).ok())
                .and_then(|(found, command)| lotar::cli::handlers::task::elsewhere::holder_of_named_ticket(&command, &found.path));
            let error = format!("{error}{}", holder.map(|holder| format!(" {holder}")).unwrap_or_default());
            let renderer = output::OutputRenderer::new(format.clone(), output::LogLevel::Warn);
            if verify_command {
                std::process::exit(lotar::cli::handlers::verify::fail(&error, &renderer));
            }
            renderer.emit_error(error);
            std::process::exit(1);
        }
    });
    // `usage` is machine-wide, so it runs without a tasks directory (DEV-862).
    if !matches!(cli.command, Commands::Usage { .. })
        && let Err(err) = lotar::config::resolution::check_cli_default_project(&resolver.path)
    {
        let early_level = if cli.verbose { output::LogLevel::Info } else { cli.log_level };
        output::OutputRenderer::new(cli.format, early_level).emit_error(format_args!("Invalid --config override: {}", err));
        std::process::exit(1);
    }

    // Create output renderer
    let effective_level = if cli.verbose { output::LogLevel::Info } else { cli.log_level };
    let renderer = output::OutputRenderer::new(cli.format, effective_level);
    warn_unreadable_env(&cli.command, &renderer);
    if let Some(warning) = lotar::cli::separator::options_as_text_warning(&args) {
        renderer.emit_warning(warning);
    }

    // In an agent job the writes are the job's, whatever name the command
    // carries; at a terminal they are the person's (DEV-2516).
    let _caller = (!cli.command.serves_others() && !matches!(cli.command, Commands::Usage { .. }))
        .then(|| lotar::services::job_identity::act_as_process(&resolver.path, true));
    if let Err(refusal) = lotar::services::job_actions::check_command(&cli.command) {
        renderer.emit_error(refusal);
        std::process::exit(1);
    }

    // Execute the command
    let result = match cli.command {
        Commands::Add(args) => {
            renderer.log_info("BEGIN ADD");
            match AddHandler::execute_with_finding(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(added) => {
                    // Use the shared output rendering function
                    if added.task_id.ends_with("-PREVIEW") {
                        // Dry run preview already printed
                    } else {
                        AddHandler::render_add_result(&added, cli.project.as_deref(), &resolver, &renderer);
                    }
                    renderer.log_info("END ADD status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END ADD status=err");
                    Err(e)
                }
            }
        }
        Commands::Agent(args) => {
            renderer.log_info("BEGIN AGENT");
            match AgentHandler::execute(args.action, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END AGENT status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END AGENT status=err");
                    Err(e)
                }
            }
        }
        Commands::Automation(args) => {
            renderer.log_info("BEGIN AUTOMATION");
            match AutomationHandler::execute(args.action, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END AUTOMATION status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END AUTOMATION status=err");
                    Err(e)
                }
            }
        }
        Commands::Show(args) => match TaskHandler::execute(Some(TaskAction::Show(args)), cli.project.as_deref(), &resolver, &renderer) {
            Ok(()) => Ok(()),
            Err(e) => {
                renderer.emit_error(&e);
                Err(e)
            }
        },
        Commands::Edit(args) => match TaskHandler::execute(Some(TaskAction::Edit(args)), cli.project.as_deref(), &resolver, &renderer) {
            Ok(()) => Ok(()),
            Err(e) => {
                renderer.emit_error(&e);
                Err(e)
            }
        },
        Commands::List(args) => {
            renderer.log_info("BEGIN LIST");
            let task_action = TaskAction::List(args);
            match TaskHandler::execute(Some(task_action), cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END LIST status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END LIST status=err");
                    Err(e)
                }
            }
        }
        Commands::Status { id, status, assignee, dry_run, explain } => {
            renderer.log_info("BEGIN STATUS");
            let mut status_args = StatusArgs::new(id, status, cli.project.clone());
            status_args.assignee = assignee;
            status_args.dry_run = dry_run;
            status_args.explain = explain;
            match StatusHandler::execute(status_args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END STATUS status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END STATUS status=err");
                    Err(e)
                }
            }
        }
        Commands::Priority { id, priority, dry_run, explain } => {
            renderer.log_info("BEGIN PRIORITY");
            let priority_args = PriorityArgs::new(id, priority, cli.project.clone()).with_preview(dry_run, explain);
            match PriorityHandler::execute(priority_args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END PRIORITY status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END PRIORITY status=err");
                    Err(e)
                }
            }
        }
        Commands::DueDate { id, clear: true, dry_run, explain, .. } => lotar::cli::handlers::clear_field::clear_task_field(
            &resolver,
            cli.project.as_deref(),
            &id,
            lotar::cli::handlers::clear_field::ClearableField::DueDate,
            dry_run,
            explain,
            &renderer,
        )
        .inspect_err(|e| renderer.emit_error(e)),
        Commands::DueDate { id, due_date, dry_run, explain, .. } => {
            renderer.log_info("BEGIN DUEDATE");
            let args = DueDateArgs::new(id, due_date, cli.project.clone(), dry_run, explain);
            match DueDateHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END DUEDATE status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END DUEDATE status=err");
                    Err(e)
                }
            }
        }
        Commands::Effort { id, effort, clear, dry_run, explain } => {
            renderer.log_info("BEGIN EFFORT");
            let args = lotar::cli::handlers::effort::EffortArgs::new(id, effort, clear, cli.project.clone(), dry_run, explain);
            match lotar::cli::handlers::effort::EffortHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END EFFORT status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END EFFORT status=err");
                    Err(e)
                }
            }
        }
        Commands::Assignee { id, clear: true, dry_run, explain, .. } => lotar::cli::handlers::clear_field::clear_task_field(
            &resolver,
            cli.project.as_deref(),
            &id,
            lotar::cli::handlers::clear_field::ClearableField::Assignee,
            dry_run,
            explain,
            &renderer,
        )
        .inspect_err(|e| renderer.emit_error(e)),
        Commands::Assignee { id, assignee, dry_run, explain, .. } => {
            renderer.log_info("BEGIN ASSIGNEE");
            let args = AssigneeArgs::new(id, assignee, cli.project.clone(), dry_run, explain);
            match AssigneeHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END ASSIGNEE status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END ASSIGNEE status=err");
                    Err(e)
                }
            }
        }
        Commands::Comment { id, text, message, file, dry_run, explain, ask, report } => {
            renderer.log_info("BEGIN COMMENT");
            // Resolve comment content from args: file > message > text > stdin
            let resolved_text = match lotar::cli::handlers::comment::resolve_comment_text(file, message, text) {
                Ok(text) => text,
                Err(e) => {
                    renderer.emit_error(&e);
                    std::process::exit(1);
                }
            };
            let args = CommentArgs::new(id, resolved_text, None, dry_run, explain).with_ask(ask).with_report(report.into_report());
            match CommentHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END COMMENT status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END COMMENT status=err");
                    Err(e)
                }
            }
        }
        Commands::Task { action } => {
            renderer.log_info("BEGIN TASK");
            match TaskHandler::execute(action, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END TASK status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END TASK status=err");
                    Err(e)
                }
            }
        }
        Commands::Config { action } => {
            renderer.log_info("BEGIN CONFIG");
            match ConfigHandler::execute(action, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END CONFIG status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END CONFIG status=err");
                    Err(e)
                }
            }
        }
        Commands::Init(args) => {
            renderer.log_info("BEGIN INIT");
            match ConfigHandler::execute(Some(ConfigAction::Init(args)), cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END INIT status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END INIT status=err");
                    Err(e)
                }
            }
        }
        Commands::Scan(args) => {
            renderer.log_info("BEGIN SCAN");
            match ScanHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END SCAN status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END SCAN status=err");
                    Err(e)
                }
            }
        }
        Commands::Pull(args) => {
            renderer.log_info("BEGIN PULL");
            match SyncHandler::execute(SyncDirection::Pull, &args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END PULL status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END PULL status=err");
                    Err(e)
                }
            }
        }
        Commands::Push(args) => {
            renderer.log_info("BEGIN PUSH");
            match SyncHandler::execute(SyncDirection::Push, &args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END PUSH status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END PUSH status=err");
                    Err(e)
                }
            }
        }
        Commands::Sync(args) => match args.action {
            SyncCommandAction::Check(check_args) => {
                renderer.log_info("BEGIN SYNC CHECK");
                match SyncHandler::check(&check_args, cli.project.as_deref(), &resolver, &renderer) {
                    Ok(()) => {
                        renderer.log_info("END SYNC CHECK status=ok");
                        Ok(())
                    }
                    Err(e) => {
                        renderer.emit_error(&e);
                        renderer.log_info("END SYNC CHECK status=err");
                        Err(e)
                    }
                }
            }
        },
        Commands::Serve(args) => {
            AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
            renderer.log_info("BEGIN SERVE");
            match ServeHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END SERVE status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END SERVE status=err");
                    Err(e)
                }
            }
        }
        Commands::Stats(args) => {
            renderer.log_info("BEGIN STATS");
            match StatsHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END STATS status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END STATS status=err");
                    Err(e)
                }
            }
        }
        Commands::Release(args) => {
            renderer.log_info("BEGIN RELEASE");
            match lotar::cli::handlers::ReleaseHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END RELEASE status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END RELEASE status=err");
                    Err(e)
                }
            }
        }
        Commands::Sprint(args) => {
            renderer.log_info("BEGIN SPRINT");
            match SprintHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END SPRINT status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END SPRINT status=err");
                    Err(e)
                }
            }
        }
        Commands::Changelog { since, global } => {
            use lotar::cli::handlers::changelog::{ChangelogArgs, ChangelogHandler};
            ChangelogHandler::execute(ChangelogArgs { since, global }, cli.project.as_deref(), &resolver, &renderer)
        }
        Commands::Mcp => {
            // Its tools find the folder on each call; without the flag they search as before (DEV-1972).
            let pinned = if cli.tasks_dir.is_some() { resolver.pin_for_process() } else { Ok(()) };
            pinned.map(|()| lotar::mcp::server::run_stdio_server()).map_err(Into::into).inspect_err(|e| renderer.emit_error(e))
        }
        Commands::Whoami { explain } => {
            renderer.log_info("BEGIN WHOAMI");
            let identity_project = lotar::utils::identity::effective_project(Some(resolver.path.as_path()), cli.project.as_deref());
            // Try to resolve using detector framework (with explain)
            let det = lotar::utils::identity::resolve_current_user_explain_for_project(Some(resolver.path.as_path()), identity_project.as_deref());
            if let Some(info) = det {
                if matches!(renderer.format, output::OutputFormat::Json) {
                    if explain {
                        // Augment with toggle states
                        let cfg = lotar::config::resolution::config_for_project(resolver.path.as_path(), identity_project.as_deref()).ok();
                        renderer.emit_raw_stdout(
                            serde_json::json!({
                                "user": info.user,
                                "source": info.source.to_string(),
                                "confidence": info.confidence,
                                "details": info.details,
                                "auto_identity": cfg.as_ref().map(|c| c.auto_identity),
                                "auto_identity_git": cfg.as_ref().map(|c| c.auto_identity_git)
                            })
                            .to_string(),
                        );
                    } else {
                        renderer.emit_raw_stdout(
                            serde_json::json!({
                                "user": info.user
                            })
                            .to_string(),
                        );
                    }
                } else {
                    renderer.emit_success(&info.user);
                    if explain {
                        let mut msg = format!("source: {}, confidence: {}", info.source, info.confidence);
                        if let Some(d) = info.details {
                            msg.push_str(", details: ");
                            msg.push_str(&d);
                        }
                        renderer.emit_info(&msg);
                        let cfg = lotar::config::resolution::config_for_project(resolver.path.as_path(), identity_project.as_deref()).ok();
                        if let Some(cfg) = cfg {
                            if !cfg.auto_identity {
                                renderer.emit_info("Auto identity disabled; using configured default only");
                            } else if !cfg.auto_identity_git {
                                renderer.emit_info("Git identity auto-detection disabled");
                            } else {
                                renderer.emit_info(
                                    "Resolution order: default_reporter (CLI → LOTAR_DEFAULT_REPORTER → config) → git user.name/email → system USER/USERNAME → project manifest author",
                                );
                            }
                        }
                    }
                }
                renderer.log_info("END WHOAMI status=ok");
                Ok(())
            } else {
                renderer.emit_error("Could not resolve current user");
                renderer.log_info("END WHOAMI status=err");
                Err("no-identity".into())
            }
        }
        Commands::Git { action } => {
            renderer.log_info("BEGIN GIT");
            match GitHandler::execute(action, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END GIT status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END GIT status=err");
                    Err(e)
                }
            }
        }
        Commands::Trust { status, revoke } => {
            lotar::cli::handlers::trust::TrustHandler::execute(status, revoke, &resolver, &renderer).inspect_err(|e| renderer.emit_error(e))
        }
        Commands::Usage { refresh, history, provider, since } => {
            // The folder's provider settings when there is one; usage itself is machine-wide.
            let tasks_dir = TasksDirectoryResolver::resolve_read_only(cli.tasks_dir.as_deref(), None).ok().map(|resolver| resolver.path);
            lotar::cli::handlers::usage::UsageHandler::execute(
                refresh,
                history.then_some((provider.as_deref(), since.as_deref())),
                tasks_dir.as_deref(),
                &renderer,
            )
            .inspect_err(|e| renderer.emit_error(e))
        }
        Commands::Verify(args) => {
            // Its own exit codes: 1 blocking findings, 2 could not verify (DEV-138).
            let code = lotar::cli::handlers::verify::VerifyHandler::execute(args, &resolver, &renderer);
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Commands::Completions(args) => {
            renderer.log_info("BEGIN COMPLETIONS");
            match CompletionsHandler::execute(args, cli.project.as_deref(), &resolver, &renderer) {
                Ok(()) => {
                    renderer.log_info("END COMPLETIONS status=ok");
                    Ok(())
                }
                Err(e) => {
                    renderer.emit_error(&e);
                    renderer.log_info("END COMPLETIONS status=err");
                    Err(e)
                }
            }
        }
    };

    renderer.emit_rule_changes();

    if let Err(_error) = result {
        std::process::exit(1);
    }
}

/// Name each `LOTAR_*` setting with a value LoTaR can't read, once per command:
/// the config resolves several times and skips it each time (DEV-1680).
fn warn_unreadable_env(command: &Commands, renderer: &output::OutputRenderer) {
    // Completions don't read the config, and a shell profile may run them.
    if matches!(command, Commands::Completions(_)) {
        return;
    }
    // Without `--port`, serve refuses an unreadable port variable itself.
    let serve_refuses_port = matches!(command, Commands::Serve(args) if args.port.is_none());
    for error in lotar::config::env_overrides::capture_env_override_snapshot().report.errors {
        if !(serve_refuses_port && error.key == "server_port") {
            renderer.log_warn(error);
        }
    }
}

fn show_help(request: HelpRequest) {
    let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
    match request {
        HelpRequest::Page(topic) => show_command_help(&topic),
        HelpRequest::ListAndPage { list, topic } => {
            renderer.emit_raw_stdout(&list);
            show_command_help(&topic);
        }
        HelpRequest::Overview => show_enhanced_help(),
        HelpRequest::Subcommand(text) => renderer.emit_raw_stdout(&text),
        HelpRequest::UnknownSubcommand(message) => {
            renderer.emit_error(&message);
            std::process::exit(1);
        }
    }
}

/// Show enhanced help using our help system
fn show_enhanced_help() {
    let help_system = help::HelpSystem::new(output::OutputFormat::Text, false);
    match help_system.show_global_help() {
        Ok(help_text) => {
            let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
            renderer.emit_raw_stdout(&help_text);
        }
        Err(_) => {
            // Fall back to clap's help
            let _ = Cli::try_parse_from(["lotar", "--help"]);
        }
    }
}

/// Show command-specific help
fn show_command_help(command: &str) {
    let help_system = help::HelpSystem::new(output::OutputFormat::Text, false);
    match help_system.show_command_help(command) {
        Ok(help_text) => {
            let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
            renderer.emit_raw_stdout(&help_text);
        }
        Err(e) => {
            let renderer = output::OutputRenderer::new(output::OutputFormat::Text, output::LogLevel::Warn);
            renderer.emit_error(format_args!("Error showing help for '{}': {}", command, e));
            renderer.emit_info("Run 'lotar help topics' to list every help page.");
            std::process::exit(1);
        }
    }
}
