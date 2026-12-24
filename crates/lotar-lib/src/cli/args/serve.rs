use clap::Args;

#[derive(Args)]
pub struct ServeArgs {
    /// Port to serve on (`--port`, `-p`, or a bare positional). When omitted,
    /// the port comes from the resolved config (`LOTAR_PORT` /
    /// `LOTAR_SERVER_PORT`, then the config file's `server.port`); with
    /// nothing configured anywhere, the built-in default 8080 is preferred
    /// and an OS-assigned port is used instead when it is already taken.
    /// Any explicitly requested port — including `8080` or `0` — is honored
    /// exactly: `0` binds an OS-assigned ephemeral port and a busy port
    /// fails instead of moving.
    #[arg(short = 'p', long = "port", value_name = "PORT")]
    pub port: Option<u16>,

    /// Shadow of the global `--project` option, which `serve` refuses.
    ///
    /// `serve` is the deliberate exception where `-p` selects the port, so
    /// the global project argument (whose own `-p` short would otherwise be
    /// propagated into this subcommand and clash with the port short) is
    /// scoped out here by declaring an argument with the same id. The server
    /// serves every project, so `serve --project` fails with a hint.
    #[arg(long = "project", hide = true, value_parser = refuse_project)]
    pub project: Option<String>,

    /// Host to bind to
    #[arg(long, default_value = "localhost")]
    pub host: String,

    /// Extra host name the server answers to (repeatable, or comma-separated
    /// in `LOTAR_ALLOWED_HOSTS`). Requests whose `Host` header is not
    /// localhost, an IP address, the `--host` name or one of these are
    /// rejected, which blocks DNS rebinding. `*` accepts any host.
    #[arg(long = "allow-host", value_name = "NAME", env = "LOTAR_ALLOWED_HOSTS", value_delimiter = ',')]
    pub allow_host: Vec<String>,

    /// Open browser automatically
    #[arg(long)]
    pub open: bool,

    /// Path to a directory containing custom web UI assets.
    /// When set, the server serves files from this directory instead of the bundled UI.
    /// Falls back to embedded assets if a requested file is not found.
    /// When omitted, the path comes from the config: `--config web_ui_path=...`,
    /// `LOTAR_WEB_UI_PATH`, then `web_ui_path` in the tasks folder's or the home config.
    #[arg(long, value_name = "PATH")]
    pub web_ui_path: Option<String>,

    /// Force serving only embedded UI assets, ignoring any external web_ui_path.
    /// Useful for testing that the bundled UI works correctly.
    #[arg(
        long,
        env = "LOTAR_WEB_UI_EMBEDDED",
        value_parser = clap::builder::BoolishValueParser::new(),
        default_value_t = false
    )]
    pub web_ui_embedded: bool,

    /// Exit (status 0) when the lotar binary is replaced, for example by
    /// `brew upgrade`, so a service manager (launchd, systemd) starts the new
    /// version. Running agent jobs are stopped first. Only useful when
    /// something restarts the server.
    #[arg(
        long,
        env = "LOTAR_SERVE_EXIT_ON_UPGRADE",
        value_parser = clap::builder::BoolishValueParser::new(),
        default_value_t = false
    )]
    pub exit_on_upgrade: bool,
}

fn refuse_project(_: &str) -> Result<String, String> {
    Err("'--project' was removed from `serve`: the server serves every project (pick one in the UI or with `?project=` in the API)".to_string())
}
