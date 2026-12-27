//! DEV-2036: `config show` prints the keys a config file reads.

use std::fs;

use crate::common::{TestFixtures, lotar_cmd};

/// Every key of more than one word that `config show` prints, off its default.
const CONFIG: &str = r##"default:
  strict_members: true
members: [ana]
issue:
  states: [Open, Doing, Review, Landing, Asking, Stuck, Shipped, Dropped]
  done_states: [Shipped, Dropped]
  waiting_states: [Asking]
  blocked_states: [Stuck]
  work_states: [Doing]
  merging_states: [Landing]
  review_states: [Review]
  wont_do_states: [Dropped]
  types: [Feature, Defect]
  bug_types: [Defect]
  tags: [ui]
  tag_properties:
    ui: { color: "#0ea5e9" }
custom:
  fields: [affects]
  field_properties:
    affects: { type: version }
ui:
  custom_fields_from: config
scan:
  signal_words: [ZAP]
  ticket_patterns: ["ZAP-[0-9]+"]
  enable_ticket_words: false
  enable_mentions: false
  strip_attributes: false
auto:
  populate_members: false
  set_reporter: false
  reciprocal_relationships: false
  link_mentions: false
  assign_on_status: false
  codeowners_assign: false
  tags_from_path: false
  branch_infer_type: false
  branch_infer_status: false
  branch_infer_priority: false
  identity_git: false
agent:
  context_enabled: false
  context_extension: .notes
branch:
  type_aliases: { feat: Feature }
  status_aliases: { wip: Doing }
  priority_aliases: { hot: High }
"##;

/// What `config show --explain` prints for a global config of `content`, in
/// which `config validate` finds no key lotar doesn't read.
fn show(content: &str) -> String {
    let fixtures = TestFixtures::new();
    fs::write(fixtures.tasks_root.join("config.yml"), content).unwrap();
    let checked = lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(["config", "validate"]).assert().success().get_output().clone();
    let printed = format!("{}{}", String::from_utf8_lossy(&checked.stdout), String::from_utf8_lossy(&checked.stderr));
    assert!(!printed.contains("has no effect"), "{printed}");
    let output = lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(["config", "show", "--explain"]).assert().success().get_output().clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    stdout.split_once("canonical YAML:\n").unwrap().1.to_string()
}

#[test]
fn config_show_output_works_as_a_config_file() {
    let shown = show(CONFIG);
    let keys: Vec<&str> = CONFIG.lines().filter_map(|line| line.trim().split_once(':')).map(|(key, _)| key).filter(|key| key.contains('_')).collect();
    let missing: Vec<&str> = keys.into_iter().filter(|key| !shown.contains(&format!("  {key}:"))).collect();
    assert!(missing.is_empty(), "not printed as the file spells them: {missing:?}\n{shown}");
    assert!(shown.contains("strict_members: true # (global)"), "{shown}");
    assert_eq!(show(&shown), shown, "the printed config, saved as the file, gives the same settings");
}
