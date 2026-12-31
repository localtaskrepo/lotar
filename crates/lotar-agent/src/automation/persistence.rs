use crate::automation::types::{AutomationFile, AutomationRule, AutomationRuleSet, SharedRules};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::utils::file_version::{read_if_exists, version_of};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::cell::Cell;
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

/// A scope's name and file: the project's, else the repository's.
fn scope_file(tasks_dir: &Path, project: Option<&str>) -> (&'static str, PathBuf) {
    match project {
        Some(prefix) => ("project", crate::utils::paths::project_automation_path(tasks_dir, prefix)),
        None => ("global", crate::utils::paths::global_automation_path(tasks_dir)),
    }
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
    let path: &[&str] = if matches!(automation, Some(serde_yaml_ng::Value::Sequence(_))) { &["automation"] } else { &["automation", "rules"] };
    let mut broken = Vec::new();
    // Every round leaves out one more broken rule.
    let kept = loop {
        let failed = Cell::new(None);
        let reader = RulesFromText { path, broken: &broken, failed: &failed };
        let err = match reader.deserialize(serde_yaml_ng::Deserializer::from_str(content)) {
            Ok(rules) => break rules,
            Err(err) => err,
        };
        let Some(index) = failed.get() else {
            return Err(LoTaRError::from(strict_error));
        };
        broken.push(index);
        let name = match rules.get(index).and_then(|rule| rule.get("name")) {
            Some(serde_yaml_ng::Value::String(name)) => format!(" '{name}'"),
            Some(serde_yaml_ng::Value::Number(name)) => format!(" '{name}'"),
            _ => String::new(),
        };
        skipped.push(format!("rule {}{name} is skipped, the other rules run: {err}", index + 1));
    };
    if skipped.is_empty() {
        return Err(LoTaRError::from(strict_error));
    }
    Ok((AutomationFile { automation: AutomationRuleSet::Rules { rules: kept, max_iterations, shared } }, skipped))
}

/// Reads the rule list at `path` from the YAML text, without the rules at the `broken` positions. A
/// `serde_yaml_ng::Value` can't stand in for the text: it holds a bare `1` as a number, which a text field refuses,
/// and no longer knows how it was written (DEV-2450).
struct RulesFromText<'a> {
    path: &'a [&'a str],
    broken: &'a [usize],
    /// Set to the position of the rule that didn't parse.
    failed: &'a Cell<Option<usize>>,
}

impl<'de> DeserializeSeed<'de> for RulesFromText<'_> {
    type Value = Vec<AutomationRule>;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for RulesFromText<'_> {
    type Value = Vec<AutomationRule>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a list of rules")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut rules = Vec::new();
        while let Some(key) = map.next_key::<serde_yaml_ng::Value>()? {
            match self.path.split_first() {
                Some((first, rest)) if key.as_str() == Some(*first) => {
                    rules = map.next_value_seed(RulesFromText { path: rest, ..self })?;
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(rules)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut rules = Vec::new();
        for index in 0.. {
            if self.broken.contains(&index) {
                seq.next_element::<IgnoredAny>()?;
                continue;
            }
            match seq.next_element::<AutomationRule>() {
                Ok(Some(rule)) => rules.push(rule),
                Ok(None) => break,
                Err(err) => {
                    self.failed.set(Some(index));
                    return Err(err);
                }
            }
        }
        Ok(rules)
    }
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

    /// DEV-2450: beside a broken rule, a bare number in a text field took its valid rule out too.
    #[test]
    fn a_bare_number_in_a_text_field_loads_beside_broken_rules() {
        for (action, written) in [
            ("set: { title: 5 }", "title: '5'"),
            ("set: { effort: 5 }", "effort: '5'"),
            ("add: { release: 1.0 }", "release: '1.0'"),
            ("add: { sprint: 1 }", "sprint: '1'"),
            ("run: { command: echo, args: [1] }", "- '1'"),
        ] {
            let valid = format!("    - name: num\n      on: {{ updated: {{ {action} }} }}\n");
            let broken = "    - name: broken\n      onn: { updated: { comment: hi } }\n";
            for (head, form) in [("automation:\n  rules:\n", "rules"), ("automation:\n", "list")] {
                let alone: AutomationFile = serde_yaml_ng::from_str(&format!("{head}{valid}{GOOD}")).unwrap();
                let content = format!("{head}{broken}{valid}{broken}{GOOD}");
                let (file, skipped) = parse_lenient(&content).expect("loads");
                assert_eq!(file.automation.rules(), alone.automation.rules(), "{action} ({form}): {skipped:?}");
                let yaml = to_canonical_yaml(&file).unwrap();
                assert!(yaml.contains(written), "{action}: {yaml}");
                assert_eq!(skipped.len(), 2, "{skipped:?}");
                assert!(skipped[0].starts_with("rule 1 'broken' is skipped"), "{skipped:?}");
                assert!(skipped[1].starts_with("rule 3 'broken' is skipped"), "{skipped:?}");
                assert!(serde_yaml_ng::from_str::<AutomationFile>(&content).is_err(), "validate stays strict");
            }
        }
    }

    /// DEV-2450: an anchor may stand elsewhere in the file, also in a rule that is skipped or under a stray key.
    #[test]
    fn a_rule_with_an_anchor_from_elsewhere_loads_beside_a_broken_rule() {
        let content = "x-shared: &stray { sprint: 1 }\nautomation:\n  rules:\n    - name: 2027\n      onn: &on { updated: { add: { release: 1.0 } } }\n    - name: a\n      on: *on\n    - name: b\n      on: { updated: { add: *stray } }\n";
        let (file, skipped) = parse_lenient(content).expect("loads");
        let expected =
            "automation:\n  - { name: a, on: { updated: { add: { release: '1.0' } } } }\n  - { name: b, on: { updated: { add: { sprint: '1' } } } }\n";
        let expected: AutomationFile = serde_yaml_ng::from_str(expected).unwrap();
        assert_eq!(file.automation.rules(), expected.automation.rules(), "{skipped:?}");
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].starts_with("rule 1 '2027' is skipped"), "{skipped:?}");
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
