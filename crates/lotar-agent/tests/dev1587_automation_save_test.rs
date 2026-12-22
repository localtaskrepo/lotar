//! DEV-1587: saving rules never drops what the file holds besides them: a
//! rule lotar can't parse refuses the save, comments stay, and the write is
//! atomic and keeps a linked file linked.

use lotar_agent::automation::types::AutomationFile;
use lotar_agent::services::automation_service::AutomationService;
use lotar_agent::trust::{TrustService, TrustState};
use lotar_agent::utils::paths;
use std::path::{Path, PathBuf};

const TYPO: &str = "# team rules\nautomation:\n  rules:\n    - name: Good\n      on: { created: { add: { tags: [auto] } } }\n    - name: Typo\n      when: { status: { equls: Done } }\n      on: { updated: { add: { tags: [x] } } }\n";

const COMMENTED: &str = "\
# Our rules, see the wiki.
automation:
  max_iterations: 3 # enough
  rules:
    # New tickets get a tag.
    - name: Tag new
      on: { created: { add: { tags: [auto] } } } # one line

    # --- Done ---

    # Tell the team.
    - name: Done
      # only real work
      when:
        status: Done # not WontDo
      on:
        updated:
          comment: finished
    # Runs a script.
    - name: Script
      on:
        created:
          run: |
            echo one
            # a line of the script
# the end
";

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
    std::fs::write(paths::global_config_path(&tasks_dir), "default.project: TEST\nissue.states: [Todo, Done]\n").unwrap();
    (tmp, tasks_dir)
}

/// Save the rules of `current`, changed by `edit`, over a file holding `current`, as a REST client does.
fn save(current: &str, edit: impl FnOnce(&mut Vec<serde_yaml_ng::Value>)) -> String {
    let (_tmp, tasks_dir) = workspace();
    let path = paths::global_automation_path(&tasks_dir);
    std::fs::write(&path, current).unwrap();
    let mut sent: serde_yaml_ng::Value = serde_yaml_ng::from_str(&AutomationService::inspect(&tasks_dir, None).unwrap().scope_yaml).unwrap();
    edit(sent["automation"]["rules"].as_sequence_mut().unwrap());
    save_yaml(&tasks_dir, &path, &serde_yaml_ng::to_string(&sent).unwrap())
}

fn save_yaml(tasks_dir: &Path, path: &Path, sent: &str) -> String {
    assert!(AutomationService::set(tasks_dir, None, sent).unwrap().updated);
    let saved = std::fs::read_to_string(path).unwrap();
    let (saved_file, sent_file): (AutomationFile, AutomationFile) = (serde_yaml_ng::from_str(&saved).unwrap(), serde_yaml_ng::from_str(sent).unwrap());
    assert!(lotar_agent::automation::persistence::files_effectively_equal(&saved_file, &sent_file), "the file holds the sent rules:\n{saved}");
    saved
}

fn yaml(text: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(text).unwrap()
}

#[test]
fn a_save_over_a_rule_lotar_cant_parse_is_refused() {
    for project in [None, Some("TEST")] {
        let (_tmp, tasks_dir) = workspace();
        let path = project.map_or_else(|| paths::global_automation_path(&tasks_dir), |prefix| paths::project_automation_path(&tasks_dir, prefix));
        std::fs::write(&path, TYPO).unwrap();

        for sent in ["{ name: Good, on: { created: { add: { tags: [new] } } } }", "{ name: Good, on: { created: { add: { tags: [auto] } } } }"] {
            let sent = format!("automation:\n  rules:\n    - {sent}\n");
            let error = match AutomationService::set(&tasks_dir, project, &sent) {
                Ok(outcome) => panic!("{project:?}: saved, updated: {}", outcome.updated),
                Err(error) => error.to_string(),
            };
            assert!(error.contains("rule 2 'Typo'") && error.contains("equls"), "names the rule and the key: {error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), TYPO);
        }
    }
}

#[test]
fn a_stray_key_beside_the_rules_refuses_the_save_too() {
    let (_tmp, tasks_dir) = workspace();
    let path = paths::global_automation_path(&tasks_dir);
    let current = "automation:\n  max_iteration: 3\n  rules: []\n";
    std::fs::write(&path, current).unwrap();
    let error = AutomationService::set(&tasks_dir, None, "automation:\n  max_iterations: 4\n  rules: []\n").err().expect("refused").to_string();
    assert!(error.contains("max_iteration"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
}

#[test]
fn changing_one_rule_keeps_every_comment() {
    let saved = save(COMMENTED, |rules| rules[1]["on"]["updated"]["comment"] = yaml("shipped"));
    assert_eq!(saved, COMMENTED.replace("comment: finished", "comment: shipped"));
}

#[test]
fn turning_a_rule_off_and_renaming_it_keeps_every_comment() {
    let saved = save(COMMENTED, |rules| {
        rules[1]["enabled"] = yaml("false");
        rules[1]["name"] = yaml("Finished");
    });
    let expected = COMMENTED.replace("- name: Done\n", "- name: Finished\n").replace("comment: finished\n", "comment: finished\n      enabled: false\n");
    assert_eq!(saved, expected);
}

#[test]
fn a_changed_script_goes_with_its_last_hash_line() {
    let saved = save(COMMENTED, |rules| rules[2]["on"]["created"]["run"] = yaml("echo two"));
    let (before, _) = COMMENTED.split_once("run: |").unwrap();
    assert_eq!(saved, format!("{before}run: echo two\n# the end\n"));
}

/// `triggers` is an old spelling of `when`, so the changed key can't be patched in.
#[test]
fn a_rule_that_cant_be_edited_in_place_is_rewritten_alone() {
    let current = COMMENTED.replace("      when:\n", "      triggers:\n");
    let saved = save(&current, |rules| rules[1]["when"]["status"] = yaml("Todo"));
    let (before, _) = current.split_once("    - name: Done").unwrap();
    let (_, after) = current.split_once("comment: finished\n").unwrap();
    assert!(saved.starts_with(before) && saved.ends_with(after) && !saved.contains("triggers"), "{saved}");
}

/// Rules that share a block through a YAML anchor keep sharing it, unless the change takes the anchor away.
#[test]
fn yaml_anchors_between_rules_survive_a_change() {
    let current = "automation:\n  rules:\n    # one\n    - name: A\n      when: &done # both\n        status: Done\n      on: { updated: { comment: a } }\n    # two\n    - name: B\n      when: *done\n      on: { updated: { comment: b } }\n    # three\n    - name: C\n      # inside\n      on: { updated: { comment: c } }\n";
    let off = save(current, |rules| rules[1]["enabled"] = yaml("false"));
    assert_eq!(off, current.replace("comment: b } }\n", "comment: b } }\n      enabled: false\n"));

    let gone = save(current, |rules| drop(rules.remove(0)));
    assert!(!gone.contains("*done") && gone.contains("# two\n    - name: B") && gone.ends_with(current.split_once("    # three").unwrap().1), "{gone}");
}

/// A list lotar can't edit line by line is still saved, as canonical YAML under the kept header.
#[test]
fn a_one_line_rule_list_is_rewritten() {
    let saved = save("# top\nautomation:\n  rules: [{ name: A, on: { created: { add: { tags: [a] } } } }]\n", |rules| rules[0]["name"] = yaml("B"));
    assert!(saved.starts_with("# top\n"), "{saved}");
}

#[test]
fn added_removed_and_moved_rules_keep_the_other_comments() {
    let added = save(COMMENTED, |rules| rules.push(yaml("{ name: New, on: { created: { add: { tags: [n] } } } }")));
    let (before, _) = COMMENTED.split_once("# the end").unwrap();
    assert!(added.starts_with(before) && added.ends_with("# the end\n"), "{added}");

    // A removed rule takes the comment directly above it along; the section comment stays.
    let removed = save(COMMENTED, |rules| drop(rules.remove(1)));
    assert!(!removed.contains("Tell the team"), "{removed}");
    for kept in ["# Our rules", "# enough", "# New tickets", "# one line", "# --- Done ---", "# Runs a script.\n    - name: Script", "# the end"] {
        assert!(removed.contains(kept), "{kept}:\n{removed}");
    }

    let moved = save(COMMENTED, |rules| rules.swap(1, 2));
    assert_eq!(moved.matches('#').count(), COMMENTED.matches('#').count(), "{moved}");
    assert!(moved.contains("# Runs a script.\n    - name: Script") && moved.contains("# Tell the team.\n    - name: Done"), "{moved}");
}

#[test]
fn max_iterations_and_a_bare_rule_list_keep_comments() {
    let (_tmp, tasks_dir) = workspace();
    let path = paths::global_automation_path(&tasks_dir);
    std::fs::write(&path, COMMENTED).unwrap();
    let sent = AutomationService::inspect(&tasks_dir, None).unwrap().scope_yaml.replace("max_iterations: 3", "max_iterations: 5");
    assert_eq!(save_yaml(&tasks_dir, &path, &sent), COMMENTED.replace("max_iterations: 3", "max_iterations: 5"));

    let bare = "automation:\n# first\n- name: A\n  on: { created: { add: { tags: [a] } } }\n# second\n- name: B\n  on: { created: { add: { tags: [b] } } }\n";
    let saved = save(bare, |rules| rules[0]["on"]["created"]["add"]["tags"] = yaml("[c]"));
    assert_eq!(
        saved,
        bare.replace("[a]", "[c]")
            .replace("{ created: { add: { tags: [c] } } }", "\n    created:\n      add:\n        tags:\n        - c")
            .replace("on: \n", "on:\n")
    );
}

#[test]
fn a_trusted_workspace_stays_trusted_after_a_save() {
    let (_tmp, tasks_dir) = workspace();
    let path = paths::global_automation_path(&tasks_dir);
    std::fs::write(&path, COMMENTED).unwrap();
    TrustService::trust(&tasks_dir).unwrap();
    let sent = AutomationService::inspect(&tasks_dir, None).unwrap().scope_yaml.replace("echo one", "echo two");
    save_yaml(&tasks_dir, &path, &sent);
    assert_eq!(TrustService::state(&tasks_dir), TrustState::Trusted);
}

/// The hub's shared rules file can be a link into a config folder: the save changes the file it points to.
#[cfg(unix)]
#[test]
fn a_save_replaces_the_file_atomically_and_keeps_a_link() {
    use std::os::unix::fs::MetadataExt;
    let (tmp, tasks_dir) = workspace();
    let target = tmp.path().join("shared.yml");
    std::fs::write(&target, COMMENTED).unwrap();
    let path = paths::global_automation_path(&tasks_dir);
    std::os::unix::fs::symlink("../shared.yml", &path).unwrap();
    let before = std::fs::metadata(&target).unwrap().ino();

    let sent = AutomationService::inspect(&tasks_dir, None).unwrap().scope_yaml.replace("finished", "shipped");
    save_yaml(&tasks_dir, &path, &sent);
    assert!(std::fs::symlink_metadata(&path).unwrap().is_symlink(), "still a link");
    assert!(std::fs::read_to_string(&target).unwrap().contains("shipped"));
    assert_ne!(std::fs::metadata(&target).unwrap().ino(), before, "a new file took the old one's place");
}
