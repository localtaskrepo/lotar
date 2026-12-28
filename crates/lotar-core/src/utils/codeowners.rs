use std::fs;
use std::path::{Path, PathBuf};

/// The patterns that cover every file. `/*` is none of them: it covers only
/// the files in the repository root (DEV-1859). GitLab reads `/` as `/**/*`.
const CATCH_ALL_PATTERNS: [&str; 6] = ["*", "**", "/**", "**/*", "/**/*", "/"];

#[derive(Debug, Clone)]
pub struct Rule {
    pub pattern: String,
    pub owners: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CodeOwners {
    pub rules: Vec<Rule>,
}

impl CodeOwners {
    pub fn load_from_repo(repo_root: &Path) -> Option<Self> {
        let candidates = [
            repo_root.join(".github").join("CODEOWNERS"),
            repo_root.join("CODEOWNERS"),
            repo_root.join("docs").join("CODEOWNERS"),
            repo_root.join(".gitlab").join("CODEOWNERS"),
        ];
        let path = candidates.iter().find(|p| p.is_file())?.to_path_buf();
        let content = fs::read_to_string(&path).ok()?;
        let rules = parse_rules(&content);
        Some(CodeOwners { rules })
    }

    /// The first individual owner of the last catch-all rule. Team slugs
    /// (`org/team`) are skipped: a team is not an assignee (DEV-287). So are
    /// the owners `is_assignable` refuses (DEV-1679).
    pub fn default_owner(&self, is_assignable: impl Fn(&str) -> bool) -> Option<String> {
        let rule = self.rules.iter().rfind(|rule| CATCH_ALL_PATTERNS.contains(&rule.pattern.as_str()))?;
        let mut owners = rule.owners.iter().map(|owner| owner.trim_start_matches('@'));
        owners.find(|owner| !owner.contains('/') && is_assignable(owner)).map(str::to_string)
    }
}

fn parse_rules(content: &str) -> Vec<Rule> {
    let mut rules = Vec::new();
    for raw in content.lines() {
        // A `#` at the start of a word starts a comment.
        let mut parts = raw.split_whitespace().take_while(|word| !word.starts_with('#'));
        if let Some(pattern) = parts.next() {
            let owners: Vec<String> = parts.map(|s| s.to_string()).collect();
            if owners.is_empty() {
                continue;
            }
            rules.push(Rule { pattern: pattern.to_string(), owners });
        }
    }
    rules
}

pub fn repo_root_from_tasks_root(tasks_root: &Path) -> Option<PathBuf> {
    crate::utils::git::find_repo_root(&crate::workspace::code_dir(tasks_root).unwrap_or_else(|| tasks_root.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_owner(content: &str) -> Option<String> {
        CodeOwners { rules: parse_rules(content) }.default_owner(|_| true)
    }

    #[test]
    fn default_owner_is_the_first_person_of_the_catch_all_rule() {
        for pattern in CATCH_ALL_PATTERNS {
            assert_eq!(default_owner(&format!("{pattern} @bob\n")).as_deref(), Some("bob"), "{pattern}");
        }
        assert_eq!(default_owner("# Comments ignored\n* @alice\n/src/** @bob\ndocs/** @docs\n").as_deref(), Some("alice"));
        assert_eq!(default_owner("* @alice\n/** @bob\n").as_deref(), Some("bob"), "the last catch-all rule wins");
        // A team slug is not an assignee (DEV-287).
        assert_eq!(default_owner("* @team/default\n"), None);
        assert_eq!(default_owner("* @acme/platform @bob\n").as_deref(), Some("bob"));
    }

    #[test]
    fn default_owner_ignores_rules_for_some_of_the_files() {
        for pattern in ["/*", "/*/**", "*.ext", "/src/**", "docs/"] {
            assert_eq!(default_owner(&format!("* @alice\n{pattern} @bob\n")).as_deref(), Some("alice"), "{pattern}");
            assert_eq!(default_owner(&format!("{pattern} @bob\n")), None, "{pattern}");
        }
    }

    #[test]
    fn a_comment_after_whitespace_ends_the_line() {
        assert_eq!(default_owner("* @carol # default\n").as_deref(), Some("carol"));
        assert_eq!(default_owner("* @carol\t#default @dave\n").as_deref(), Some("carol"));
        assert_eq!(default_owner("* @org/team # core\n"), None);
        assert_eq!(default_owner("*  # nobody yet\n"), None);
        assert_eq!(parse_rules("/docs/c#/ @erin\n")[0].pattern, "/docs/c#/", "a # inside a word is no comment");
    }

    #[test]
    fn default_owner_skips_owners_that_cannot_be_assigned() {
        let owners = CodeOwners { rules: parse_rules("* @stranger @carol\n") };
        assert_eq!(owners.default_owner(|owner| owner != "stranger").as_deref(), Some("carol"));
        assert_eq!(owners.default_owner(|_| false), None);
    }
}
