use crate::automation::types::{AutomationFile, AutomationRule, AutomationRuleSet, SharedRules};
use crate::errors::{LoTaRError, LoTaRResult};
use std::fs;
use std::path::{Path, PathBuf};

pub fn load_global_automation(tasks_dir: &Path) -> LoTaRResult<Option<AutomationFile>> {
    let path = crate::utils::paths::global_automation_path(tasks_dir);
    load_automation_from_path(&path)
}

pub fn load_project_automation(tasks_dir: &Path, project: &str) -> LoTaRResult<Option<AutomationFile>> {
    let path = crate::utils::paths::project_automation_path(tasks_dir, project);
    load_automation_from_path(&path)
}

pub fn load_home_automation() -> LoTaRResult<Option<AutomationFile>> {
    if !crate::config::persistence::home_config_honored() {
        return Ok(None);
    }

    let path = resolve_home_automation_path()?;
    load_automation_from_path(&path)
}

/// The lock file around reading a scope's automation file and writing it again.
const AUTOMATION_LOCK_NAME: &str = "automation";
/// The version of a scope without an automation file.
const NO_FILE_VERSION: &str = "none";

/// A scope's name and file: the project's, else the repository's.
fn scope_file(tasks_dir: &Path, project: Option<&str>) -> (&'static str, PathBuf) {
    match project {
        Some(prefix) => ("project", crate::utils::paths::project_automation_path(tasks_dir, prefix)),
        None => ("global", crate::utils::paths::global_automation_path(tasks_dir)),
    }
}

/// The file's bytes, `None` when there is no file.
fn read_if_exists(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// What a client sends back with its save to show which file it read (DEV-2266).
/// A leading byte order mark doesn't count: a marked file reads like a plain one (DEV-2034).
fn version_of(content: Option<&[u8]>) -> String {
    const BOM: &[u8] = "\u{feff}".as_bytes();
    content.map_or_else(|| NO_FILE_VERSION.to_string(), |content| blake3::hash(content.strip_prefix(BOM).unwrap_or(content)).to_hex().to_string())
}

/// Save the rules of a scope (the project's file, else the repository's) and
/// say whether the file changed (DEV-102: the same rules leave it untouched).
/// A current file that doesn't parse strictly refuses the save, which would
/// delete what lotar can't read from it (DEV-1587). With `expected_version`,
/// so does a file that is no longer the one [`load_scope_strict`] read
/// (DEV-2266). A trusted workspace stays trusted.
pub fn save_automation(tasks_dir: &Path, project: Option<&str>, file: &AutomationFile, expected_version: Option<&str>) -> LoTaRResult<bool> {
    let (scope, path) = scope_file(tasks_dir, project);
    let dir = path.parent().unwrap_or(tasks_dir);
    fs::create_dir_all(dir)?;
    if crate::utils::paths::global_config_path(tasks_dir).is_file() {
        crate::storage::manager::ensure_runtime_gitignore(tasks_dir);
    }
    let _lock = crate::storage::safety::acquire_storage_lock(dir, AUTOMATION_LOCK_NAME)?;
    let unreadable = |err: &dyn std::fmt::Display| LoTaRError::ValidationError(format!("Failed to read the current {scope} automation file: {err}"));
    let existing = read_if_exists(&path).map_err(|err| unreadable(&err))?;
    if expected_version.is_some_and(|expected| expected != version_of(existing.as_deref())) {
        return Err(LoTaRError::Conflict(format!(
            "The {scope} automation rules changed since they were loaded; nothing was saved. Load them again and repeat your change"
        )));
    }
    let payload = match existing {
        Some(content) => {
            let content = String::from_utf8(content).map_err(|err| unreadable(&err))?;
            let content = crate::utils::yaml::without_bom(&content);
            let current = serde_yaml_ng::from_str::<AutomationFile>(content).map_err(|err| {
                // The lenient parse names the rule.
                let problem = parse_lenient(content).map_or_else(|_| err.to_string(), |(_, skipped)| skipped.join("; "));
                LoTaRError::ValidationError(format!(
                    "Rules not saved: the current {scope} automation file doesn't parse, and saving would delete what LoTaR can't read: {problem}. \
                     Fix it in the file first; `lotar config validate` lists every problem"
                ))
            })?;
            if files_effectively_equal(&current, file) {
                return Ok(false);
            }
            to_yaml_preserving(content, &current, file)?
        }
        None => to_canonical_yaml(file)?,
    };
    crate::trust::TrustService::rewrite(tasks_dir, || write_automation_file(&path, &payload))?;
    Ok(true)
}

/// `file` written over the text the user wrote: only the rules and settings
/// that differ from `current` change, so comments and formatting elsewhere stay
/// (DEV-1587). A file that can't be edited into exactly `file` becomes
/// canonical YAML.
fn to_yaml_preserving(existing: &str, current: &AutomationFile, file: &AutomationFile) -> LoTaRResult<String> {
    let parse = |text: &str| serde_yaml_ng::from_str::<AutomationFile>(text).ok();
    let (old, new) = (current.automation.rules(), file.automation.rules());
    let path: &[&str] = match current.automation {
        AutomationRuleSet::List(_) => &["automation"],
        AutomationRuleSet::Rules { .. } => &["automation", "rules"],
    };
    let values = |rules: &[AutomationRule]| rules.iter().map(serde_yaml_ng::to_value).collect::<Result<Vec<_>, _>>();
    let with_rules = if old == new {
        None
    } else {
        let reads_as =
            |text: &str, index: usize| serde_yaml_ng::from_str::<Vec<AutomationRule>>(text).is_ok_and(|rules| rules.as_slice() == &new[index..=index]);
        let verify = |text: &str| parse(text).is_some_and(|patched| patched.automation.rules() == new);
        crate::config::yaml_patch::patch_items(existing, path, &values(old)?, &values(new)?, reads_as, verify)
            .and_then(|text| parse(&text).map(|patched| (text, patched)))
    };
    let (text, base) = with_rules.as_ref().map_or((existing, current), |(text, base)| (text.as_str(), base));
    if files_effectively_equal(base, file) {
        return Ok(text.to_string());
    }
    let canonical = to_canonical_yaml(file)?;
    let patched = crate::config::yaml_patch::patch_keys(text, &to_canonical_yaml(base)?, &canonical, |text| {
        parse(text).is_some_and(|patched| files_effectively_equal(&patched, file))
    });
    Ok(patched.unwrap_or(canonical))
}

pub fn to_canonical_yaml(file: &AutomationFile) -> LoTaRResult<String> {
    #[derive(serde::Serialize)]
    struct AutomationFileOutput {
        automation: AutomationRulesOutput,
    }

    #[derive(serde::Serialize)]
    struct AutomationRulesOutput {
        #[serde(skip_serializing_if = "Option::is_none")]
        max_iterations: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        shared: Option<SharedRules>,
        rules: Vec<AutomationRule>,
    }

    let rules = file.automation.rules().to_vec();
    let output = AutomationFileOutput {
        automation: AutomationRulesOutput { max_iterations: file.automation.max_iterations(), shared: file.automation.shared().cloned(), rules },
    };
    serde_yaml_ng::to_string(&output).map_err(LoTaRError::from)
}

/// Whether two automation files carry the same COMPLETE effective rules
/// (DEV-102 no-op boundary), compared under the same projection
/// [`to_canonical_yaml`] serializes: the ordered rule list plus
/// `max_iterations` and `shared`.
///
/// Parse-normalized spellings compare equal — a bare rule list versus the
/// `rules:` map form, serde aliases such as `triggers`/`when`, scalar/list
/// condition shorthands, and scalar/singleton-list actions, except the
/// variant-sensitive assignee placeholders, so equivalent syntax does not rewrite
/// the stored file. Anything that changes matching behavior does not
/// compare equal: rule content, rule ORDER, `max_iterations`, cooldowns,
/// names, conditions, and actions are all part of the comparison.
///
/// Comments and unknown extensions in the stored raw file are invisible
/// here by design: a semantically equal submission preserves them (and the
/// file's bytes/mtime) instead of canonical-reformatting the file; removing
/// such raw-only content requires editing the file, not `set`.
pub fn files_effectively_equal(a: &AutomationFile, b: &AutomationFile) -> bool {
    a.automation.rules() == b.automation.rules()
        && a.automation.max_iterations() == b.automation.max_iterations()
        && a.automation.shared() == b.automation.shared()
}

/// A scope's automation file (the project's, else the repository's) exactly as
/// written: a key lotar doesn't know fails it (`config validate`). `None` when
/// there is no file.
pub fn load_scope_strict(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<(Option<AutomationFile>, String)> {
    let content = read_if_exists(&scope_file(tasks_dir, project).1)?;
    let version = version_of(content.as_deref());
    let Some(content) = content else {
        return Ok((None, version));
    };
    let content = String::from_utf8(content).map_err(|err| LoTaRError::SerializationError(err.to_string()))?;
    let file = crate::utils::yaml::from_str::<AutomationFile>(&content).map_err(LoTaRError::from)?;
    Ok((Some(file), version))
}

fn load_automation_from_path(path: &Path) -> LoTaRResult<Option<AutomationFile>> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path)?;
    let (file, skipped) = parse_lenient(&content)?;
    if !skipped.is_empty() && first_warning(path, &content) {
        for problem in skipped {
            eprintln!("[lotar][warn] {}: {problem}. `lotar config validate` lists every problem in the file.", path.display());
        }
    }
    Ok(Some(file))
}

/// Whether this process hasn't warned about this file with this content yet: one command loads it more than once.
fn first_warning(path: &Path, content: &str) -> bool {
    use std::hash::{Hash, Hasher};
    static WARNED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (path, content).hash(&mut hasher);
    let key = hasher.finish();
    let Ok(mut warned) = WARNED.lock() else {
        return true;
    };
    if warned.contains(&key) {
        return false;
    }
    warned.push(key);
    true
}

/// Parse an automation file for running it (DEV-1165): a rule that doesn't parse, such as one with a key lotar
/// doesn't know, is left out and the other rules load; a stray key beside `rules:` is ignored. Returns the file and
/// one line per thing left out. A file that isn't YAML or holds no rule list fails as a whole.
pub fn parse_lenient(content: &str) -> LoTaRResult<(AutomationFile, Vec<String>)> {
    let content = crate::utils::yaml::without_bom(content);
    let strict_error = match serde_yaml_ng::from_str::<AutomationFile>(content) {
        Ok(file) => return Ok((file, Vec::new())),
        Err(err) => err,
    };
    let Ok(value) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(content) else {
        return Err(LoTaRError::from(strict_error));
    };
    let mut skipped = Vec::new();
    let automation = value.get("automation");
    let (rules, max_iterations, shared) = match automation {
        Some(serde_yaml_ng::Value::Sequence(rules)) => (rules, None, None),
        Some(serde_yaml_ng::Value::Mapping(map)) => {
            let Some(serde_yaml_ng::Value::Sequence(rules)) = map.get("rules") else {
                return Err(LoTaRError::from(strict_error));
            };
            let mut max_iterations = None;
            let mut shared = None;
            for (key, entry) in map {
                match key.as_str() {
                    Some("rules") => {}
                    Some("max_iterations") => match serde_yaml_ng::from_value::<Option<u32>>(entry.clone()) {
                        Ok(value) => max_iterations = value,
                        Err(err) => skipped.push(format!("`max_iterations` is ignored: {err}")),
                    },
                    Some("shared") => match serde_yaml_ng::from_value::<SharedRules>(entry.clone()) {
                        Ok(value) => shared = Some(value),
                        Err(_) => {
                            skipped.push("`shared` is ignored, the instance's shared rules apply: it takes true, false or a list of rule names".to_string())
                        }
                    },
                    _ => skipped.push(format!("unknown key `{}` beside `rules:` is ignored", key.as_str().unwrap_or("?"))),
                }
            }
            (rules, max_iterations, shared)
        }
        _ => return Err(LoTaRError::from(strict_error)),
    };
    let mut kept = Vec::with_capacity(rules.len());
    for (index, rule) in rules.iter().enumerate() {
        match serde_yaml_ng::from_value::<AutomationRule>(rule.clone()) {
            Ok(rule) => kept.push(rule),
            Err(err) => {
                let name = rule.get("name").and_then(serde_yaml_ng::Value::as_str).map(|name| format!(" '{name}'")).unwrap_or_default();
                skipped.push(format!("rule {}{name} is skipped, the other rules run: {err}", index + 1));
            }
        }
    }
    if skipped.is_empty() {
        return Err(LoTaRError::from(strict_error));
    }
    Ok((AutomationFile { automation: AutomationRuleSet::Rules { rules: kept, max_iterations, shared } }, skipped))
}

/// Replace the file atomically. A link, such as a hub's shared rules kept in a
/// config folder, stays one: the file it points to is replaced.
fn write_automation_file(path: &Path, payload: &str) -> LoTaRResult<()> {
    let path = match fs::canonicalize(path) {
        Ok(target) => target,
        // A link to a file that doesn't exist yet.
        Err(_) => fs::read_link(path).map_or_else(|_| path.to_path_buf(), |target| path.parent().unwrap_or(Path::new("")).join(target)),
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::storage::safety::atomic_write_file(&path, payload)?;
    Ok(())
}

/// The home automation file's path, whether or not it exists.
pub fn resolve_home_automation_path() -> LoTaRResult<PathBuf> {
    let home_dir = dirs::home_dir().ok_or_else(|| LoTaRError::IoError(std::io::Error::new(std::io::ErrorKind::NotFound, "Home directory not found")))?;
    let legacy_file = home_dir.join(".lotar");
    if legacy_file.is_dir() {
        return Ok(legacy_file.join("automation.yml"));
    }
    Ok(home_dir.join(".lotar.automation.yml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "    - name: Tag new\n      on: { created: { add: { tags: [auto] } } }\n";

    /// DEV-1165: an unknown key on one rule left every rule in the file off; now only that rule stays off.
    #[test]
    fn a_rule_with_an_unknown_key_is_skipped_and_the_others_load() {
        for bad in [
            "    - name: Described\n      description: extra\n      on: { created: { add: { tags: [x] } } }\n",
            "    - name: Typo\n      when: { status: { equls: Done } }\n      on: { created: { add: { tags: [x] } } }\n",
        ] {
            let content = format!("automation:\n  rules:\n{bad}{GOOD}");
            let (file, skipped) = parse_lenient(&content).expect("loads");
            let names: Vec<_> = file.automation.rules().iter().map(|rule| rule.name.clone().unwrap_or_default()).collect();
            assert_eq!(names, ["Tag new"], "{content}");
            assert_eq!(skipped.len(), 1, "{skipped:?}");
            assert!(skipped[0].starts_with("rule 1 '"), "{skipped:?}");
            assert!(skipped[0].contains("unknown field"), "{skipped:?}");
            assert!(serde_yaml_ng::from_str::<AutomationFile>(&content).is_err(), "validate stays strict");
        }
    }

    #[test]
    fn a_stray_key_beside_rules_is_ignored() {
        let content = format!("automation:\n  max_iteration: 3\n  max_iterations: 4\n  rules:\n{GOOD}");
        let (file, skipped) = parse_lenient(&content).expect("loads");
        assert_eq!(file.automation.rules().len(), 1);
        assert_eq!(file.automation.max_iterations(), Some(4));
        assert_eq!(skipped, ["unknown key `max_iteration` beside `rules:` is ignored"]);
    }

    #[test]
    fn a_file_without_a_rule_list_still_fails() {
        for content in ["automation: [", "automation: 3\n", "automation:\n  rule: []\n"] {
            assert!(parse_lenient(content).is_err(), "{content}");
        }
        let (file, skipped) = parse_lenient(&format!("automation:\n{GOOD}")).expect("list form loads");
        assert_eq!((file.automation.rules().len(), skipped.len()), (1, 0));
    }

    /// DEV-1305: `shared:` survives a save and a lenient load; a wrong type is reported and ignored.
    #[test]
    fn shared_round_trips_and_a_wrong_type_is_ignored() {
        let file: AutomationFile = serde_yaml_ng::from_str(&format!("automation:\n  shared: [Triage]\n  rules:\n{GOOD}")).unwrap();
        let yaml = to_canonical_yaml(&file).unwrap();
        assert!(yaml.contains("shared:\n  - Triage"), "{yaml}");
        let again: AutomationFile = serde_yaml_ng::from_str(&yaml).unwrap();
        assert!(files_effectively_equal(&file, &again));
        let off: AutomationFile = serde_yaml_ng::from_str(&format!("automation:\n  shared: false\n  rules:\n{GOOD}")).unwrap();
        assert!(!files_effectively_equal(&file, &off), "a changed `shared:` is a change");
        assert_eq!(off.automation.shared(), Some(&SharedRules::All(false)));

        for bad in ["3", "null", "~"] {
            let content = format!("automation:\n  shared: {bad}\n  rules:\n{GOOD}");
            assert!(serde_yaml_ng::from_str::<AutomationFile>(&content).is_err(), "strict load refuses `shared: {bad}`");
            let (file, skipped) = parse_lenient(&content).unwrap();
            assert_eq!(file.automation.shared(), None, "`shared: {bad}` falls back to all shared rules");
            assert_eq!(file.automation.rules().len(), 1);
            assert!(skipped[0].contains("`shared` is ignored"), "{skipped:?}");
        }
    }

    /// DEV-1366: the canonical YAML (rule editor, `/api/automation/show`) leaves out unset fields; with every one
    /// written as `null` the standards rules grew from 97 KB to 550 KB.
    #[test]
    fn canonical_yaml_leaves_out_unset_fields_and_round_trips() {
        let content = "automation:\n  rules:\n    - name: Ask\n      cooldown: 5m\n      when:\n        all:\n          - status: Done\n          - work:\n              landed: false\n      on:\n        updating:\n          refuse: not yet\n        job_completed:\n          set:\n            status: Review\n          agent:\n            model: opus\n          run:\n            command: echo\n    - name: Draft\n      enabled: false\n";
        let file: AutomationFile = serde_yaml_ng::from_str(content).unwrap();
        let yaml = to_canonical_yaml(&file).unwrap();
        assert!(!yaml.contains("null") && !yaml.contains("{}") && !yaml.contains("[]"), "{yaml}");
        let again: AutomationFile = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(file.automation.rules(), again.automation.rules());
    }
}
