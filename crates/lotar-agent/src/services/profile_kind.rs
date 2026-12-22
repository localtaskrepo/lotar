//! What an agent profile's job does, from its name (DEV-1208): the one
//! classification the queue, the job rounds and the Agents page share.

/// A profile's kind is the first word of its name (`review-after-claude`
/// reviews, `fix-retry` fixes) when that word is one lotar knows, else the
/// first kind its name contains (`light-review` reviews, as the queue and the
/// review verdict always read it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    Release,
    Merge,
    Review,
    Fix,
    Triage,
}

impl ProfileKind {
    /// Every kind, those the queue starts first first.
    pub const ALL: [Self; 5] = [Self::Release, Self::Merge, Self::Review, Self::Fix, Self::Triage];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Merge => "merge",
            Self::Review => "review",
            Self::Fix => "fix",
            Self::Triage => "triage",
        }
    }

    /// The queue's start order at the same priority: work that finishes started
    /// work goes first (0, 1, 2), any other job last (3).
    pub const fn start_rank(self) -> u8 {
        match self {
            Self::Release => 0,
            Self::Merge => 1,
            Self::Review => 2,
            Self::Fix | Self::Triage => 3,
        }
    }

    /// The kind of a profile name, `@` and case aside; `None` for a profile
    /// of no known kind or none.
    pub fn of(profile: &str) -> Option<Self> {
        let name = profile.trim().trim_start_matches('@').to_ascii_lowercase();
        let first = name.split('-').next().unwrap_or_default();
        Self::ALL.into_iter().find(|kind| kind.as_str() == first).or_else(|| Self::ALL.into_iter().find(|kind| name.contains(kind.as_str())))
    }
}

#[cfg(test)]
mod tests {
    use super::ProfileKind;

    #[test]
    fn the_first_word_names_the_kind_else_the_name_contains_it() {
        let kind = |name: &str| ProfileKind::of(name).map(ProfileKind::as_str);
        assert_eq!(kind("review-after-claude"), Some("review"));
        assert_eq!(kind("@Fix-Retry"), Some("fix"));
        assert_eq!(kind("merge"), Some("merge"));
        assert_eq!(kind("release"), Some("release"));
        assert_eq!(kind("triage-codex"), Some("triage"));
        assert_eq!(kind("research"), None);
        assert_eq!(kind("light-review"), Some("review"));
        assert_eq!(kind("codereviewer"), Some("review"));
        assert_eq!(kind("fix-review"), Some("fix"), "the first word wins");
        assert_eq!(kind(""), None);
    }
}
