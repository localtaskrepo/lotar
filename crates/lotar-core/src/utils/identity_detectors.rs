use std::fmt;
use std::path::{Path, PathBuf};

/// Identity resolution source
#[derive(Clone, Debug)]
pub enum IdentitySource {
    /// The author a CLI or MCP process named when it sent its write to the
    /// running instance (DEV-1030).
    Caller,
    ConfigDefaultReporter,
    ProjectManifestAuthor,
    GitUserName,
    GitUserEmail,
    EnvUser,
    EnvUsername,
}

impl fmt::Display for IdentitySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IdentitySource::Caller => write!(f, "the caller's X-Lotar-Actor header"),
            IdentitySource::ConfigDefaultReporter => write!(f, "config.default_reporter"),
            IdentitySource::ProjectManifestAuthor => write!(f, "project manifest author"),
            IdentitySource::GitUserName => write!(f, "git user.name"),
            IdentitySource::GitUserEmail => write!(f, "git user.email"),
            IdentitySource::EnvUser => write!(f, "$USER"),
            IdentitySource::EnvUsername => write!(f, "$USERNAME"),
        }
    }
}

/// Result of a detector run
#[derive(Clone, Debug)]
pub struct IdentityDetection {
    pub user: String,
    pub source: IdentitySource,
    /// 0-100 rough confidence indicator; higher is more authoritative
    pub confidence: u8,
    /// Optional diagnostic details to aid explain output
    pub details: Option<String>,
}

/// Detector context passed to detectors
#[derive(Clone, Debug)]
pub struct DetectContext<'a> {
    pub tasks_root: Option<&'a Path>,
    pub project: Option<&'a str>,
}

impl DetectContext<'_> {
    fn config(&self) -> Option<crate::config::types::ResolvedConfig> {
        let root = self.tasks_root.map(Path::to_path_buf).unwrap_or_else(|| crate::utils::paths::tasks_root_from(Path::new(".")));
        crate::config::resolution::config_for_project(&root, self.project).ok()
    }
}

pub trait IdentityDetector {
    fn detect(&self, ctx: &DetectContext) -> Option<IdentityDetection>;
}

/// Detect from merged configuration default_reporter
pub struct ConfigDefaultReporterDetector;

impl IdentityDetector for ConfigDefaultReporterDetector {
    fn detect(&self, ctx: &DetectContext) -> Option<IdentityDetection> {
        let usable = |s: String| {
            let t = s.trim().to_string();
            // "@me" is a self-referential placeholder, never a usable identity
            if t.is_empty() || t.eq_ignore_ascii_case("@me") { None } else { Some(t) }
        };
        // The person running lotar is a per-process fact: a CLI override or
        // LOTAR_DEFAULT_REPORTER outranks a project's committed default.reporter,
        // or agents would write comments and history as the project owner (DEV-403).
        let (rep, scope) = if let Some(rep) = crate::config::resolution::active_cli_reporter_override().and_then(usable) {
            (rep, "CLI".to_string())
        } else if let Some(rep) = crate::config::env_overrides::capture_env_override_snapshot().global.default_reporter.and_then(usable) {
            (rep, "environment".to_string())
        } else {
            let rep = ctx.config()?.default_reporter.and_then(usable)?;
            let root = ctx.tasks_root.map(Path::to_path_buf).unwrap_or_else(|| crate::utils::paths::tasks_root_from(Path::new(".")));
            let project_reporter = ctx
                .project
                .and_then(|project| crate::config::persistence::load_project_config_from_dir(project, &root).ok())
                .and_then(|config| config.default_reporter);
            let scope = if project_reporter.is_some() {
                format!("project {}", ctx.project?)
            } else if crate::config::persistence::load_home_config().ok().and_then(|config| config.default_reporter).is_some() {
                "home".to_string()
            } else {
                "workspace".to_string()
            };
            (rep, scope)
        };
        Some(IdentityDetection {
            user: rep,
            source: IdentitySource::ConfigDefaultReporter,
            confidence: 100,
            details: Some(format!("{scope} configuration: default.reporter")),
        })
    }
}

/// Detect from local git config (prefer user.name then user.email)
pub struct GitConfigDetector;

impl GitConfigDetector {
    fn git_context(tasks_root: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
        let start = tasks_root.and_then(|root| root.parent().map(|p| p.to_path_buf())).or_else(|| std::env::current_dir().ok())?;
        let repo_root = crate::utils::git::find_repo_root(&start)?;
        let (_, common_dir) = crate::utils::git::metadata_dirs(&repo_root.join(".git"))?;
        let config = common_dir.join("config");
        Some((repo_root, config))
    }
}

impl IdentityDetector for GitConfigDetector {
    fn detect(&self, ctx: &DetectContext) -> Option<IdentityDetection> {
        let (repo_root, config_path) = Self::git_context(ctx.tasks_root)?;
        if !config_path.exists() {
            return None;
        }
        let contents = std::fs::read_to_string(&config_path).ok()?;
        let branch = crate::utils::git::read_current_branch(&repo_root);
        let remotes = crate::utils::git::read_remotes(&repo_root);

        let details = || {
            let mut details = format!("read from {}", config_path.to_string_lossy());
            if let Some(b) = &branch {
                details.push_str(", branch: ");
                details.push_str(b);
            }
            if !remotes.is_empty() {
                details.push_str(", remotes: ");
                details.push_str(&remotes.join(";"));
            }
            details
        };
        let user = git_config_user_section(&contents);
        if let Some(name) = user.name {
            return Some(IdentityDetection { user: name, source: IdentitySource::GitUserName, confidence: 85, details: Some(details()) });
        }
        if let Some(email) = user.email {
            return Some(IdentityDetection { user: email, source: IdentitySource::GitUserEmail, confidence: 80, details: Some(details()) });
        }
        None
    }
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct GitUserConfig {
    pub(crate) name: Option<String>,
    pub(crate) email: Option<String>,
}

/// `user.name` / `user.email` from git config text. Only the `[user]`
/// section counts (DEV-287: a merge driver's `name =` became the reporter);
/// `key=value` with or without spaces, quoted values and `#`/`;` comments
/// are understood; a later value wins, as in git.
pub(crate) fn git_config_user_section(contents: &str) -> GitUserConfig {
    let mut out = GitUserConfig::default();
    let mut in_user = false;
    for raw in contents.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let section = header.split(']').next().unwrap_or_default().trim();
            in_user = section.eq_ignore_ascii_case("user");
            continue;
        }
        if !in_user {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = git_config_value(value);
        if value.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "name" => out.name = Some(value),
            "email" => out.email = Some(value),
            _ => {}
        }
    }
    out
}

fn git_config_value(raw: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    let mut chars = raw.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '#' | ';' if !quoted => break,
            _ => out.push(c),
        }
    }
    out.trim().to_string()
}

impl IdentityDetector for ProjectManifestDetector {
    fn detect(&self, ctx: &DetectContext) -> Option<IdentityDetection> {
        for root in Self::search_roots(ctx.tasks_root) {
            // package.json
            let pkg = root.join("package.json");
            if pkg.exists()
                && let Some(author) = Self::parse_package_json(&pkg)
            {
                return Some(IdentityDetection {
                    user: author,
                    source: IdentitySource::ProjectManifestAuthor,
                    confidence: 90,
                    details: Some(format!("package.json at {}", pkg.to_string_lossy())),
                });
            }
            // Cargo.toml
            let cargo = root.join("Cargo.toml");
            if cargo.exists()
                && let Some(author) = Self::parse_cargo_toml(&cargo)
            {
                return Some(IdentityDetection {
                    user: author,
                    source: IdentitySource::ProjectManifestAuthor,
                    confidence: 88,
                    details: Some(format!("Cargo.toml at {}", cargo.to_string_lossy())),
                });
            }
            // .csproj (any in root)
            if let Ok(entries) = std::fs::read_dir(&root) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if let Some(ext) = p.extension().and_then(|e| e.to_str())
                        && ext.eq_ignore_ascii_case("csproj")
                        && let Some(author) = Self::parse_csproj(&p)
                    {
                        return Some(IdentityDetection {
                            user: author,
                            source: IdentitySource::ProjectManifestAuthor,
                            confidence: 85,
                            details: Some(format!(".csproj at {}", p.to_string_lossy())),
                        });
                    }
                }
            }
        }
        None
    }
}

/// Detect from environment vars
pub struct EnvUserDetector;

impl IdentityDetector for EnvUserDetector {
    fn detect(&self, _ctx: &DetectContext) -> Option<IdentityDetection> {
        if let Ok(user) = std::env::var("USER") {
            let t = user.trim();
            if !t.is_empty() {
                return Some(IdentityDetection { user: t.to_string(), source: IdentitySource::EnvUser, confidence: 60, details: Some("$USER".to_string()) });
            }
        }
        if let Ok(user) = std::env::var("USERNAME") {
            let t = user.trim();
            if !t.is_empty() {
                return Some(IdentityDetection {
                    user: t.to_string(),
                    source: IdentitySource::EnvUsername,
                    confidence: 55,
                    details: Some("$USERNAME".to_string()),
                });
            }
        }
        None
    }
}

/// Run detectors in priority order
pub fn detect_identity(ctx: &DetectContext) -> Option<IdentityDetection> {
    // Respect smart toggles
    let cfg = ctx.config();

    if let Some(cfg) = cfg.clone()
        && !cfg.auto_identity
    {
        // Smart detection disabled: honor only the configured default_reporter
        // and the OS username. Git/manifest probing stays off.
        let d = ConfigDefaultReporterDetector;
        if let Some(found) = d.detect(ctx) {
            return Some(found);
        }
        return EnvUserDetector.detect(ctx);
    }

    // Precedence: configured default > git identity > OS user > manifest author.
    // The manifest author is a static guess and must never outrank the actual
    // git/system identity when stamping tasks as the current user.
    let mut detectors: Vec<Box<dyn IdentityDetector>> = vec![Box::new(ConfigDefaultReporterDetector)];
    // Optionally include git based on toggle
    if cfg.as_ref().map(|c| c.auto_identity_git).unwrap_or(true) {
        detectors.push(Box::new(GitConfigDetector));
    }
    detectors.push(Box::new(EnvUserDetector));
    detectors.push(Box::new(ProjectManifestDetector));

    for d in detectors {
        if let Some(found) = d.detect(ctx) {
            return Some(found);
        }
    }
    None
}

/// The person at this machine, from git or the OS account, skipping the
/// configured reporter: an agent's process sets that to its own name with
/// LOTAR_DEFAULT_REPORTER (DEV-1526).
pub fn detect_local_person(ctx: &DetectContext) -> Option<IdentityDetection> {
    let cfg = ctx.config();
    let auto = cfg.as_ref().map(|c| c.auto_identity).unwrap_or(true);
    if auto
        && cfg.as_ref().map(|c| c.auto_identity_git).unwrap_or(true)
        && let Some(found) = GitConfigDetector.detect(ctx)
    {
        return Some(found);
    }
    EnvUserDetector.detect(ctx)
}

/// Detect from common project manifests (package.json, Cargo.toml, .csproj)
pub struct ProjectManifestDetector;

impl ProjectManifestDetector {
    fn search_roots(tasks_root: Option<&Path>) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        // Prefer repo root if available
        if let Some(start) = tasks_root.and_then(|root| root.parent().map(|p| p.to_path_buf())).or_else(|| std::env::current_dir().ok()) {
            if let Some(repo) = crate::utils::git::find_repo_root(&start) {
                roots.push(repo);
            }
            // Also check the immediate start dir in case not at repo root
            roots.push(start);
        }
        // Dedup while preserving order
        roots.dedup();
        roots
    }

    fn parse_package_json(path: &Path) -> Option<String> {
        let contents = std::fs::read_to_string(path).ok()?;
        let json: serde_json::Value = serde_json::from_str(&contents).ok()?;
        // author can be string or object
        if let Some(author) = json.get("author") {
            if author.is_string() {
                let s = author.as_str()?.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            } else if let Some(name) = author.get("name").and_then(|v| v.as_str()) {
                let s = name.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            } else if let Some(email) = author.get("email").and_then(|v| v.as_str()) {
                let s = email.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
        // contributors array fallback
        if let Some(contribs) = json.get("contributors").and_then(|v| v.as_array())
            && let Some(first) = contribs.first()
        {
            if first.is_string() {
                let s = first.as_str()?.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            } else if let Some(name) = first.get("name").and_then(|v| v.as_str()) {
                let s = name.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            } else if let Some(email) = first.get("email").and_then(|v| v.as_str()) {
                let s = email.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
        None
    }

    fn parse_cargo_toml(path: &Path) -> Option<String> {
        let contents = std::fs::read_to_string(path).ok()?;
        // naive match authors = ["Name <email>", ...]
        // Try find the first quoted string inside authors array
        let mut in_authors = false;
        for line in contents.lines() {
            let l = line.trim();
            if l.starts_with("authors") && l.contains('[') {
                in_authors = true;
                // try inline array
                if let Some(start) = l.find('[')
                    && let Some(end) = l[start + 1..].find(']')
                {
                    let inner = &l[start + 1..start + 1 + end];
                    if let Some(val) = Self::first_quoted(inner) {
                        return Some(Self::extract_name_or_email(&val));
                    }
                    in_authors = false;
                }
                continue;
            }
            if in_authors {
                if l.contains(']') {
                    in_authors = false;
                }
                if let Some(val) = Self::first_quoted(l) {
                    return Some(Self::extract_name_or_email(&val));
                }
            }
        }
        None
    }

    fn parse_csproj(path: &Path) -> Option<String> {
        let contents = std::fs::read_to_string(path).ok()?;
        // minimal XML tag search for <Authors>...</Authors>
        if let Some(start) = contents.find("<Authors>")
            && let Some(end) = contents[start + 9..].find("</Authors>")
        {
            let inner = &contents[start + 9..start + 9 + end];
            let s = inner.trim();
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
        None
    }

    fn first_quoted(s: &str) -> Option<String> {
        let mut start = None;
        for (i, ch) in s.char_indices() {
            if ch == '"' {
                if start.is_none() {
                    start = Some(i + 1);
                } else {
                    let Some(st) = start else { break };
                    return Some(s[st..i].to_string());
                }
            }
        }
        None
    }

    fn extract_name_or_email(s: &str) -> String {
        // If string like "Name <email>", return Name; else entire string
        if let Some(idx) = s.find('<') {
            return s[..idx].trim().to_string();
        }
        s.trim().to_string()
    }
}

#[cfg(test)]
mod git_config_tests {
    use super::*;

    #[test]
    fn only_the_user_section_counts() {
        let config = "[merge \"npm-merge-driver\"]\n\tname = automatically merge npm lockfiles\n[user]\n\tname=\"Real Person\" # me\n\temail = real@example.com ; work\n";
        assert_eq!(git_config_user_section(config), GitUserConfig { name: Some("Real Person".into()), email: Some("real@example.com".into()) });
        assert_eq!(git_config_user_section("[core]\n\tname = x\n"), GitUserConfig::default());
    }
}
