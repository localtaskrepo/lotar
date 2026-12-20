use crate::api_server;
use crate::cli::ServeArgs;
use crate::cli::handlers::CommandHandler;
use crate::config::persistence;
use crate::output::OutputRenderer;
use crate::routes;
use crate::web_server::{self, WebServerConfig};
use crate::workspace::TasksDirectoryResolver;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

/// Built-in serve port used only when no source configured a port at all.
pub(crate) const DEFAULT_SERVE_PORT: u16 = 8080;

/// Where the effective serve port came from. Sources are ranked exactly like
/// the documented config precedence; the winner supplies both the value and
/// the label, so an error never blames a layer the value did not come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PortSource {
    /// `--port` / `-p` / positional on the serve command itself.
    CliFlag,
    /// `lotar --config server.port=...` (inline override layer).
    ConfigOverride,
    /// `LOTAR_PORT` / `LOTAR_SERVER_PORT` (via the env override machinery).
    Environment,
    /// `server.port` in the honored home config (`~/.lotar`).
    HomeConfig,
    /// `server.port` in the global config (`.tasks/config.yml`).
    GlobalConfig,
    /// `server.port` in the config of the instance the folder names (DEV-1303).
    InstanceConfig,
    /// Nothing configured a port anywhere; the built-in default applies.
    ImplicitDefault,
}

impl PortSource {
    /// Human-readable note appended to bind errors naming the requester.
    fn note(self) -> &'static str {
        match self {
            PortSource::CliFlag => " (port requested via --port)",
            PortSource::ConfigOverride => " (port set by --config server.port)",
            PortSource::Environment => " (port set by LOTAR_PORT/LOTAR_SERVER_PORT)",
            PortSource::HomeConfig => " (port set by home config server.port)",
            PortSource::GlobalConfig => " (port set by config server.port)",
            PortSource::InstanceConfig => " (port set by instance config server.port)",
            PortSource::ImplicitDefault => "",
        }
    }

    fn label(self) -> &'static str {
        match self {
            PortSource::CliFlag => "cli",
            PortSource::ConfigOverride => "config-override",
            PortSource::Environment => "env",
            PortSource::HomeConfig => "home-config",
            PortSource::GlobalConfig => "config",
            PortSource::InstanceConfig => "instance-config",
            PortSource::ImplicitDefault => "built-in-default",
        }
    }

    /// Only the built-in default may move to an OS-assigned port when busy.
    fn allows_fallback(self) -> bool {
        matches!(self, PortSource::ImplicitDefault)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ServePortSelection {
    pub(crate) port: u16,
    pub(crate) source: PortSource,
}

/// Pure selection over per-layer explicit ports, each carrying presence
/// (not value) metadata. Ranking mirrors the documented precedence:
/// CLI flag > `--config` > env > home config > global config > built-in.
/// Every explicit layer is strict; only the all-absent case is
/// fallback-eligible. No value comparisons: an explicit request for the
/// built-in default number is still an explicit request.
fn select_port(
    cli_flag: Option<u16>,
    config_override: Option<u16>,
    env: Option<u16>,
    home_config: Option<u16>,
    global_config: Option<u16>,
) -> ServePortSelection {
    let (port, source) = if let Some(port) = cli_flag {
        (port, PortSource::CliFlag)
    } else if let Some(port) = config_override {
        (port, PortSource::ConfigOverride)
    } else if let Some(port) = env {
        (port, PortSource::Environment)
    } else if let Some(port) = home_config {
        (port, PortSource::HomeConfig)
    } else if let Some(port) = global_config {
        (port, PortSource::GlobalConfig)
    } else {
        (DEFAULT_SERVE_PORT, PortSource::ImplicitDefault)
    };
    ServePortSelection { port, source }
}

/// Resolve the effective serve port with true layer provenance.
///
/// `--port` wins once. Otherwise the first layer that explicitly configures
/// a port — `--config`, then env, then the home config, then the global
/// config; where home ranks lowest, the global and then the instance config
/// before home — supplies both the value and the label. Genuine configuration
/// errors (an unparseable config file that might have configured the port,
/// or an invalid `LOTAR_PORT`) are propagated so serve fails before binding
/// instead of silently moving ports; a merely missing optional config is the
/// normal implicit-default case.
fn resolve_serve_port(cli_port: Option<u16>, tasks_root: &Path) -> Result<ServePortSelection, String> {
    if let Some(port) = cli_port {
        return Ok(select_port(Some(port), None, None, None, None));
    }

    let config_override = crate::config::resolution::active_cli_port_override();

    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot();
    if let Some(err) = env_snapshot.report.errors.iter().find(|err| err.key == "server_port") {
        return Err(format!("Invalid port configured in {}: {}", err.env_var, err.message));
    }
    let env = env_snapshot.report.applied_keys.contains("server_port").then_some(env_snapshot.resolved.server_port);

    let home_config = persistence::home_config_server_port()?;
    let global_config = persistence::config_file_server_port(&crate::utils::paths::global_config_path(tasks_root), "global config")?;

    let selection = select_port(cli_port, config_override, env, home_config, global_config);
    // Where home ranks lowest, the repository's port and then, in a served
    // folder, the instance's win over home's, as `config show` reports
    // (DEV-1031, DEV-1303). A folder that only names the instance doesn't
    // take its port (DEV-1348).
    if !matches!(selection.source, PortSource::HomeConfig | PortSource::ImplicitDefault) || !crate::config::instance::home_lowest(tasks_root) {
        return Ok(selection);
    }
    if let Some(port) = global_config {
        return Ok(ServePortSelection { port, source: PortSource::GlobalConfig });
    }
    if let Some(instance) = crate::config::instance::hub_layer_root(tasks_root)
        && let Some(port) = persistence::config_file_server_port(&crate::utils::paths::global_config_path(&instance), "instance config")?
    {
        return Ok(ServePortSelection { port, source: PortSource::InstanceConfig });
    }
    Ok(selection)
}

// Config-file port provenance (presence + value + error policy) lives in
// `config::persistence` so serve, the generic resolution chain, and source
// labels share one home/env/global chain instead of duplicating raw reads.

/// Host spelling for advertised URLs: a bare IPv6 literal must be
/// bracketed (`http://[::1]:8080/`) so browsers and parsers resolve it;
/// IPv4 and hostnames pass through unchanged. The `Host:` banner line and
/// the bind itself keep the raw user-provided value.
/// Whether the bind address only accepts connections from this machine.
fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost") || bare.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Host names the server answers to besides loopback names and IP literals:
/// the `--host` name itself (when it is a name) and every `--allow-host`.
fn allowed_host_names(host: &str, extra: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = extra.into_iter().map(|name| name.trim().to_string()).filter(|name| !name.is_empty()).collect();
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<std::net::IpAddr>().is_err() && !bare.is_empty() {
        names.push(bare.to_string());
    }
    names
}

fn url_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') { format!("[{}]", host) } else { host.to_string() }
}

/// The address other processes on this machine reach the server at: a
/// loopback address when it listens on every interface or on `localhost`.
fn local_url(host: &str, port: u16) -> String {
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    let reach = match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) if ip.is_unspecified() => "127.0.0.1".to_string(),
        Ok(std::net::IpAddr::V6(ip)) if ip.is_unspecified() => "[::1]".to_string(),
        _ if bare.eq_ignore_ascii_case("localhost") => "127.0.0.1".to_string(),
        _ => url_host(host),
    };
    format!("http://{reach}:{port}")
}

/// A successfully bound serve socket plus the ports that matter for the
/// banner and the fallback notice.
#[derive(Debug)]
pub(crate) struct BoundPort {
    pub(crate) listener: TcpListener,
    /// Further listeners on the same port (the ::1 socket of `localhost`).
    pub(crate) extra: Vec<TcpListener>,
    pub(crate) preferred_port: u16,
    pub(crate) actual_port: u16,
    pub(crate) fell_back: bool,
}

impl BoundPort {
    fn new(mut listeners: Vec<TcpListener>, preferred_port: u16, fell_back: bool) -> Result<Self, String> {
        if listeners.is_empty() {
            return Err("No socket was bound".to_string());
        }
        let listener = listeners.remove(0);
        let extra = listeners;
        let actual_port = listener.local_addr().map(|addr| addr.port()).map_err(|err| format!("Failed to inspect the bound socket: {}", err))?;
        Ok(Self { listener, extra, preferred_port, actual_port, fell_back })
    }
}

/// Bind the serve socket.
///
/// The tuple form `(host, port)` keeps IPv6 literal hosts bindable. Only an
/// AddrInUse failure of a fallback-eligible (implicit default) preferred
/// port retries once with an OS-assigned port on the same host; every other
/// failure — including permission errors and unresolvable hosts — aborts
/// with the established `Failed to bind` error prefix. No probe/close dance
/// happens here: the successful listener itself is kept and served on.
fn bind_server_socket(host: &str, preferred_port: u16, allow_fallback: bool, source_note: &str) -> Result<BoundPort, String> {
    match web_server::bind_host(host, preferred_port) {
        Ok(listeners) => BoundPort::new(listeners, preferred_port, false),
        Err(err) if allow_fallback && err.kind() == std::io::ErrorKind::AddrInUse => {
            let listener = web_server::bind_host(host, 0)
                .map_err(|fallback_err| format!("Failed to bind to {}:0 (fallback after port {} was in use): {}", host, preferred_port, fallback_err))?;
            BoundPort::new(listener, preferred_port, true)
        }
        Err(err) => Err(format!("Failed to bind to {}:{}{}: {}", host, preferred_port, source_note, err)),
    }
}

/// Handler for serve command
pub struct ServeHandler;

impl CommandHandler for ServeHandler {
    type Args = ServeArgs;
    type Result = Result<(), String>;

    fn execute(args: Self::Args, _project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let ServeArgs { port, host, open, web_ui_path, web_ui_embedded, allow_host, exit_on_upgrade, .. } = args;

        // Resolve web_ui_path: CLI/env first, then fall back to global config
        let effective_web_ui_path = web_ui_path.or_else(|| persistence::load_global_config(Some(&resolver.path)).ok().and_then(|cfg| cfg.web_ui_path));

        // The port check runs first: it names the config layer that does not parse.
        let selection = resolve_serve_port(port, &resolver.path)?;
        let hub = routes::hub::Hub::load(&resolver.absolute_path()?)?;
        // The hub is the instance its served folders share settings and rules with (DEV-1031).
        if let Some(hub) = &hub {
            crate::config::instance::register(hub.primary(), hub.roots().map(Path::to_path_buf));
        }
        renderer.log_info(format_args!(
            "serve: host={} port={} port_source={} open={} web_ui_path={:?} embedded_only={}",
            host,
            selection.port,
            selection.source.label(),
            open,
            effective_web_ui_path,
            web_ui_embedded
        ));

        renderer.emit_success("Starting LoTaR web server...");

        // Bind before advertising readiness so the URL banner only ever
        // appears for a socket this process owns. `--port 0` binds an
        // OS-assigned ephemeral port; the banner then reports the actual
        // bound port. A bind failure (e.g. occupied port) aborts the command
        // with a non-zero exit instead of logging after a "ready" banner.
        // The implicit built-in default port is the single exception: when
        // nothing configured a port and the default is already taken, the
        // server moves once to an OS-assigned port on the same host and says
        // so; every explicitly configured port keeps DEV-76's strict
        // fail-fast semantics.
        let bound = bind_server_socket(&host, selection.port, selection.source.allows_fallback(), selection.source.note())?;
        let actual_port = bound.actual_port;

        if bound.fell_back {
            renderer.emit_warning(format_args!("Default port {} is already in use on {}; serving on port {} instead", bound.preferred_port, host, actual_port));
        }

        pin_process_tasks_dir(resolver)?;
        // The server looks after the jobs and queues of every folder it serves (DEV-1029).
        let folders = match &hub {
            Some(hub) => hub.roots().map(Path::to_path_buf).collect(),
            None => vec![resolver.path.clone()],
        };
        // One worker runs every served folder's queue, under this folder's
        // limit (DEV-1145); the CLI and MCP write through this address (DEV-1030),
        // recorded before the address is printed, so a command run then finds it.
        if let Err(err) = crate::services::instance::record_instance(&folders, Some(&local_url(&host, actual_port))) {
            renderer.emit_warning(format_args!("Cannot record the served folders for the CLI and their shared queue worker: {err}"));
        }
        renderer.emit_raw_stdout(format_args!("   Host: {}", host));
        let port_line = format!("   Port: {}", actual_port);
        if crate::output::stdout_styling_enabled(&renderer.format) {
            let styled = if bound.fell_back { crate::output::ansi_bold_highlight(&port_line) } else { crate::output::ansi_bold(&port_line) };
            renderer.emit_raw_stdout(format_args!("{}", styled));
        } else {
            renderer.emit_raw_stdout(format_args!("{}", port_line));
        }
        // The URL line always stays plain: scripts and the smoke harness
        // parse it, so it must never carry ANSI sequences. IPv6 literals are
        // bracketed so the advertised URL is actually navigable.
        let advertised_host = url_host(&host);
        renderer.emit_raw_stdout(format_args!("   URL: http://{}:{}", advertised_host, actual_port));
        // Written once the socket is bound, never by a start that fails: the
        // services log then shows which build served on this machine from when
        // until the next one's line (the release skill's soak, DEV-1412).
        renderer.emit_raw_stdout(format_args!("   Build: lotar {}, serving since {}", lotar_core::VERSION, lotar_core::utils::time::now_rfc3339()));

        if !is_loopback_host(&host) {
            renderer.emit_warning(format_args!(
                "Listening on {} makes the API reachable from other machines. It has no authentication and can change tasks, config and automation rules (which run shell commands). Only do this on a trusted network or behind your own authentication.",
                host
            ));
        }

        // Build web server config from CLI args
        let web_config = WebServerConfig {
            web_ui_path: effective_web_ui_path.map(PathBuf::from),
            embedded_only: web_ui_embedded,
            allowed_hosts: allowed_host_names(&host, allow_host),
            hub,
        };

        if let Some(ref path) = web_config.web_ui_path {
            if web_config.embedded_only {
                renderer.emit_raw_stdout(format_args!("   UI: embedded (--web-ui-embedded overrides --web-ui-path)"));
            } else if path.is_dir() {
                renderer.emit_raw_stdout(format_args!("   UI: {} (custom)", path.display()));
            } else {
                renderer.emit_warning(format_args!("Custom web UI path '{}' not found, using embedded UI", path.display()));
            }
        }

        if open {
            // Open browser automatically
            let url = format!("http://{}:{}", advertised_host, actual_port);
            if let Err(e) = open_browser(&url) {
                renderer.emit_warning(format_args!("Failed to open browser: {}", e));
                renderer.emit_raw_stdout(format_args!("   Please navigate to {} manually", url));
            }
        }

        renderer.emit_warning("Press Ctrl+C to stop the server");

        // Jobs of a worker or server that exited before they ended (DEV-378),
        // now and every 30 s while the server runs (DEV-944); threads T3 Code
        // runs again with no job: T3 Code may come back later (DEV-626).
        for tasks_dir in &folders {
            crate::services::agent_job_service::AgentJobService::recover_orphaned_jobs(tasks_dir);
        }
        let watched = folders.clone();
        let url = local_url(&host, actual_port);
        std::thread::spawn(move || {
            loop {
                for tasks_dir in &watched {
                    crate::services::agent_job_service::AgentJobService::adopt_resumed_t3_threads(tasks_dir);
                }
                std::thread::sleep(std::time::Duration::from_secs(30));
                // A folder another server took over and left (DEV-1298).
                if let Err(err) = crate::services::instance::reclaim_instance(&watched, Some(&url)) {
                    eprintln!("Cannot record the served folders again: {err}");
                }
                for tasks_dir in &watched {
                    crate::services::agent_job_service::AgentJobService::recover_orphaned_jobs(tasks_dir);
                    // A worker that died leaves its entries waiting: the next
                    // one starts them (DEV-1186).
                    let _ = crate::services::agent_queue_service::AgentQueueService::resume(tasks_dir);
                }
            }
        });
        // Queue stalls (DEV-1479): one look over the served folders a minute.
        let looked = folders.clone();
        std::thread::spawn(move || {
            use crate::services::queue_stall;
            loop {
                queue_stall::check(&looked);
                std::thread::sleep(queue_stall::LOOK_EVERY);
            }
        });
        // Memory and disk holds and the disk gate's cleanups, whichever
        // process decided them, in this server's log (DEV-827, DEV-837): the
        // worker's stderr goes nowhere.
        let tasks_dir = resolver.path.clone();
        std::thread::spawn(move || {
            use crate::services::{disk_gate, memory_gate};
            let mut memory = memory_gate::HoldLog::new();
            let mut disk = disk_gate::HoldLog::new(&tasks_dir);
            loop {
                for line in memory.poll(&tasks_dir).into_iter().chain(disk.poll(&tasks_dir)) {
                    eprintln!("{line}");
                }
                std::thread::sleep(std::time::Duration::from_secs(memory_gate::HELD_RECHECK_SECS.min(disk_gate::HELD_RECHECK_SECS)));
            }
        });
        // Entries a killed worker left behind start now, not at the next
        // enqueue (DEV-592).
        for tasks_dir in &folders {
            match crate::services::agent_queue_service::AgentQueueService::resume(tasks_dir) {
                Ok(outcome) => {
                    if let Some(err) = outcome.error {
                        renderer.emit_warning(format_args!(
                            "Cannot start the agent queue worker of {} for {} queued entries: {err}",
                            tasks_dir.display(),
                            outcome.pending
                        ));
                    }
                }
                Err(err) => renderer.emit_warning(format_args!("Cannot read the agent queue of {}: {err}", tasks_dir.display())),
            }
        }

        // A service manager's stop leaves the jobs this server held for the
        // next process, as an upgrade exit does (DEV-1454).
        crate::services::agent_job_service::AgentJobService::hand_jobs_back_on_termination();
        // DEV-305: let launchd/systemd start the upgraded binary.
        if exit_on_upgrade {
            // Same watcher and exit as lotar mcp's default autoreload.
            if !crate::services::agent_job_service::AgentJobService::exit_when_binary_replaced() {
                renderer.emit_warning("Cannot watch the lotar binary; --exit-on-upgrade has no effect");
            }
        }

        let mut api_server = api_server::ApiServer::new();
        routes::initialize(&mut api_server);
        // Serve on the pre-bound listener; API and UI served together
        let mut listeners = vec![&bound.listener];
        listeners.extend(bound.extra.iter());
        web_server::serve_listeners(&api_server, &listeners, &web_config);

        Ok(())
    }
}

fn pin_process_tasks_dir(resolver: &TasksDirectoryResolver) -> Result<(), String> {
    let tasks_dir = resolver.absolute_path()?;
    let tasks_dir_value = tasks_dir.to_string_lossy().into_owned();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", tasks_dir_value);
    }
    Ok(())
}

/// Opens the URL in the default browser (cross-platform).
fn open_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    spawn_reaped(std::process::Command::new("open").arg(url))?;

    #[cfg(target_os = "linux")]
    spawn_reaped(std::process::Command::new("xdg-open").arg(url))?;

    #[cfg(target_os = "windows")]
    spawn_reaped(std::process::Command::new("cmd").args(["/c", "start", url]))?;

    Ok(())
}

/// Spawns the command and waits for it on a thread, so a long-lived serve
/// keeps no zombie child (DEV-1351).
fn spawn_reaped(cmd: &mut std::process::Command) -> Result<std::thread::JoinHandle<Option<std::process::ExitStatus>>, String> {
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    Ok(std::thread::spawn(move || child.wait().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn held_ephemeral_port() -> (TcpListener, u16) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("reserve ephemeral port");
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    #[cfg(unix)]
    #[test]
    fn spawn_reaped_waits_for_the_child() {
        let status = spawn_reaped(&mut std::process::Command::new("true")).expect("spawn true").join().expect("join reaper");
        assert!(status.is_some_and(|s| s.success()));
    }

    #[test]
    fn select_port_ranks_layers_by_documented_precedence() {
        // Arbitrary port numbers: the decision must never depend on the
        // built-in default value appearing (or not) in a layer.
        let cli = select_port(Some(11001), Some(11002), Some(11003), Some(11004), Some(11005));
        assert_eq!(cli.port, 11001);
        assert_eq!(cli.source, PortSource::CliFlag);

        let over = select_port(None, Some(11002), Some(11003), Some(11004), Some(11005));
        assert_eq!(over.port, 11002);
        assert_eq!(over.source, PortSource::ConfigOverride);

        let env = select_port(None, None, Some(11003), Some(11004), Some(11005));
        assert_eq!(env.port, 11003);
        assert_eq!(env.source, PortSource::Environment);

        let home = select_port(None, None, None, Some(11004), Some(11005));
        assert_eq!(home.port, 11004);
        assert_eq!(home.source, PortSource::HomeConfig);

        let global = select_port(None, None, None, None, Some(11005));
        assert_eq!(global.port, 11005);
        assert_eq!(global.source, PortSource::GlobalConfig);
    }

    #[test]
    fn select_port_explicit_default_number_is_still_strict() {
        // The exact regression from round 1: a --config request for 8080 (or
        // any layer asking for the default number) must not be classified as
        // the implicit default just because the value matches it.
        let over = select_port(None, Some(8080), Some(9999), Some(9998), Some(9997));
        assert_eq!(over.source, PortSource::ConfigOverride);
        assert_eq!(over.port, 8080);
        assert!(!over.source.allows_fallback());

        let env = select_port(None, None, Some(8080), Some(9998), Some(9997));
        assert_eq!(env.source, PortSource::Environment);
        assert_eq!(env.port, 8080);
        assert!(!env.source.allows_fallback());

        let home = select_port(None, None, None, Some(8080), Some(9997));
        assert_eq!(home.source, PortSource::HomeConfig);
        assert!(!home.source.allows_fallback());

        let global = select_port(None, None, None, None, Some(8080));
        assert_eq!(global.source, PortSource::GlobalConfig);
        assert!(!global.source.allows_fallback());
    }

    #[test]
    fn select_port_zero_is_an_explicit_request() {
        let over = select_port(None, Some(0), None, None, None);
        assert_eq!(over.port, 0);
        assert_eq!(over.source, PortSource::ConfigOverride);
        assert!(!over.source.allows_fallback(), "explicit 0 never falls back");
    }

    #[test]
    fn select_port_all_absent_is_the_only_fallback_case() {
        let implicit = select_port(None, None, None, None, None);
        assert_eq!(implicit.source, PortSource::ImplicitDefault);
        assert_eq!(implicit.port, DEFAULT_SERVE_PORT);
        assert!(implicit.source.allows_fallback());
    }

    #[test]
    fn loopback_binds_are_recognised() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("::"));
        assert!(!is_loopback_host("devbox.lan"));
    }

    #[test]
    fn bind_name_is_an_allowed_host() {
        assert_eq!(allowed_host_names("devbox.lan", vec!["proxy.example".into()]), vec!["proxy.example".to_string(), "devbox.lan".to_string()]);
        assert!(allowed_host_names("0.0.0.0", Vec::new()).is_empty());
    }

    #[test]
    fn local_url_reaches_wildcard_binds_through_loopback() {
        assert_eq!(local_url("0.0.0.0", 8080), "http://127.0.0.1:8080");
        assert_eq!(local_url("::", 8080), "http://[::1]:8080");
        assert_eq!(local_url("localhost", 8080), "http://127.0.0.1:8080");
        assert_eq!(local_url("127.0.0.1", 9), "http://127.0.0.1:9");
        assert_eq!(local_url("::1", 9), "http://[::1]:9");
        assert_eq!(local_url("box.lan", 9), "http://box.lan:9");
    }

    #[test]
    fn url_host_brackets_only_bare_ipv6_literals() {
        assert_eq!(url_host("::1"), "[::1]");
        assert_eq!(url_host("fe80::1"), "[fe80::1]");
        assert_eq!(url_host("[::1]"), "[::1]", "already bracketed stays as-is");
        assert_eq!(url_host("localhost"), "localhost");
        assert_eq!(url_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(url_host("0.0.0.0"), "0.0.0.0");
        assert_eq!(url_host("my.host.example"), "my.host.example");
    }

    #[test]
    fn bind_falls_back_to_os_port_only_when_allowed() {
        let (_holder, held) = held_ephemeral_port();
        let bound = bind_server_socket("127.0.0.1", held, true, "").expect("fallback bind must succeed");
        assert!(bound.fell_back);
        assert_eq!(bound.preferred_port, held);
        assert_ne!(bound.actual_port, held);
        assert_ne!(bound.actual_port, 0, "OS-assigned port must be concrete");
        // The fallback listener is live and holds its actual port.
        let probe = TcpListener::bind(("127.0.0.1", bound.actual_port));
        assert!(probe.is_err(), "bound listener must own its port");
    }

    #[test]
    fn bind_strict_failure_reports_failed_to_bind_with_note() {
        let (_holder, held) = held_ephemeral_port();
        let err = bind_server_socket("127.0.0.1", held, false, " (port set by --config server.port)").expect_err("strict bind on a held port must fail");
        assert!(err.starts_with("Failed to bind"), "prefix preserved: {err}");
        assert!(err.contains(&held.to_string()), "names the port: {err}");
        assert!(err.contains("(port set by --config server.port)"), "carries source note: {err}");
    }

    #[test]
    fn bind_free_port_is_exact_when_strict() {
        let (holder, free) = held_ephemeral_port();
        drop(holder);
        let bound = bind_server_socket("127.0.0.1", free, false, "").expect("strict bind");
        assert!(!bound.fell_back);
        assert_eq!(bound.actual_port, free);
    }

    #[test]
    fn bind_explicit_zero_is_strict_not_fallback() {
        let bound = bind_server_socket("127.0.0.1", 0, false, "").expect("port 0 binds");
        assert!(!bound.fell_back);
        assert_ne!(bound.actual_port, 0);
    }

    #[test]
    fn bind_non_addr_in_use_errors_never_fall_back() {
        // An unresolvable host fails for a non-AddrInUse reason; even with
        // fallback allowed the error must surface, not move ports.
        let err = bind_server_socket("lotar-invalid-host.invalid", DEFAULT_SERVE_PORT, true, "").expect_err("invalid host must fail");
        assert!(err.starts_with("Failed to bind"), "prefix preserved: {err}");
    }
}
