//! Local services that prove who they write for (DEV-2528): a program such as
//! a dashboard, through which a person answers, sends `lotar` commands under
//! that person's name. The instance's `server.trusted_services` names each
//! service's key file and the users it may speak for; the service names the
//! same file in `LOTAR_SERVICE_KEY_FILE`, and lotar compares the keys.
//!
//! The variable holds a path, never the key. Whoever can read the file is the
//! service, so it has to be private to the user, and out of reach of agents.

use crate::config::instance::{TrustedServices, trusted_services};
use crate::job_env::job_var;
use crate::services::state_dir::expand_home;
use crate::trust::TrustService;
use crate::utils::job_identity::ServiceCaller;
use std::path::{Path, PathBuf};

/// Names the service's key file in the environment of its `lotar` commands.
pub const KEY_FILE_VAR: &str = "LOTAR_SERVICE_KEY_FILE";
/// A shorter key could be guessed.
const MIN_KEY_LENGTH: usize = 32;

/// The key in `path`, or why it proves nothing.
fn read_key(path: &Path) -> Result<String, String> {
    let failed = |err: std::io::Error| format!("can't read the key file {}: {err}", path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path).map_err(failed)?.permissions().mode() & 0o077 != 0 {
            return Err(format!("other users can open the key file {0}: run `chmod 600 {0}`", path.display()));
        }
    }
    let key = std::fs::read_to_string(path).map_err(failed)?.trim().to_string();
    if key.len() < MIN_KEY_LENGTH {
        return Err(format!("the key in {} is shorter than {MIN_KEY_LENGTH} characters", path.display()));
    }
    Ok(key)
}

/// The file this process names, when it may act as a service: not in an
/// agent's shell, and not in a rule's `run` command, which is lotar's own work.
fn own_file() -> Option<PathBuf> {
    let path = std::env::var_os(KEY_FILE_VAR).filter(|path| !path.is_empty())?;
    let refused = super::job_identity::in_agent_shell() || job_var("LOTAR_AUTOMATION_EVENT").is_some();
    (!refused).then(|| PathBuf::from(path))
}

/// The key this process shows the running instance.
pub fn own_key() -> Option<String> {
    read_key(&own_file()?).ok()
}

/// The service that runs this command, when its key is one that `tasks_dir`
/// trusts. Without that the command goes on, unverified, and stderr says why.
pub fn from_process(tasks_dir: &Path) -> Option<ServiceCaller> {
    let found = read_key(&own_file()?).and_then(|key| {
        service_of(&key, tasks_dir).ok_or_else(|| "the key is of no service in server.trusted_services; `lotar config validate` checks them".to_string())
    });
    found
        .map_err(|reason| {
            crate::output::OutputRenderer::new(crate::output::OutputFormat::Text, crate::output::LogLevel::Warn)
                .log_warn(format_args!("{KEY_FILE_VAR} doesn't verify this command: {reason}"));
        })
        .ok()
}

/// A repository file says whom to trust only once the user trusted it.
fn trusted(found: &TrustedServices) -> bool {
    found.root.as_deref().is_none_or(TrustService::trusts_services)
}

fn configured_key(key_file: &str) -> Result<String, String> {
    let path = expand_home(key_file).filter(|path| path.is_absolute()).ok_or_else(|| format!("'{key_file}' is not an absolute path"))?;
    read_key(&path)
}

/// The service of `tasks_dir`'s config that `key` belongs to.
pub fn service_of(key: &str, tasks_dir: &Path) -> Option<ServiceCaller> {
    let found = trusted_services(tasks_dir).filter(trusted)?;
    // blake3's own comparison takes the same time for every hash.
    let sent = blake3::hash(key.trim().as_bytes());
    let (name, service) =
        found.services.into_iter().find(|(_, service)| configured_key(&service.key_file).is_ok_and(|own| blake3::hash(own.as_bytes()) == sent))?;
    Some(ServiceCaller { name, users: service.users })
}

/// Why services in `tasks_dir`'s config prove nothing, for `config validate`.
pub fn problems(tasks_dir: &Path) -> Vec<String> {
    let Some(found) = trusted_services(tasks_dir) else { return Vec::new() };
    let untrusted = found.root.as_deref().filter(|_| !trusted(&found)).map(|root| {
        format!(
            "server.trusted_services has no effect until you trust it: review `lotar trust --status --tasks-dir {0}`, then run `lotar trust --tasks-dir {0}`",
            root.display()
        )
    });
    let keys = found.services.iter().filter_map(|(name, service)| {
        let reason = configured_key(&service.key_file).err()?;
        Some(format!("server.trusted_services.{name} proves nothing: {reason}"))
    });
    untrusted.into_iter().chain(keys).collect()
}
