use predicates::prelude::*;

use crate::common;

#[test]
fn commands_without_subcommand_list_options() {
    let fixtures = common::TestFixtures::new();
    let cases: [(&[&str], &str, &[&str]); 5] = [
        (&["task"], "Available task subcommands", &["add", "list"]),
        (&["config"], "Available config subcommands", &["show", "set"]),
        (&["sprint"], "Available sprint subcommands", &["create", "list"]),
        (&["git"], "Available git subcommands", &["hooks"]),
        (&["git", "hooks"], "Available git hooks subcommands", &["install"]),
    ];

    for (args, heading, subcommands) in cases {
        let stdout = subcommands.iter().fold(predicate::str::contains(heading).boxed(), |acc, sub| acc.and(predicate::str::contains(*sub)).boxed());
        common::cargo_bin_in(&fixtures).args(args).assert().success().stdout(stdout).stderr(predicate::str::is_empty());
    }
}
