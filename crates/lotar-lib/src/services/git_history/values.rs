//! What each commit of a ticket changed in one value, such as its status, also
//! when the ticket was changed on branches that were merged later (DEV-2299).

use super::commits::TicketCommits;
use super::*;

/// One version of the ticket: a commit that changed its file, or a merge
/// whose file is neither side's.
struct Version<T> {
    commit: String,
    date: Timestamp,
    /// `None` when the file can't be read or isn't this ticket's.
    value: Option<T>,
    /// The nearest readable versions before this one, one per merged side.
    before: Vec<usize>,
    /// Every version before this one.
    ancestors: HashSet<usize>,
}

/// A change of the value by the commit itself.
pub struct ValueChange<'a, T> {
    pub commit: &'a str,
    pub date: Timestamp,
    /// The values before, one per merged side; empty where the ticket starts.
    pub old: Vec<&'a T>,
    pub new: &'a T,
}

/// The versions of one ticket, parents before their children.
pub struct ValueHistory<T> {
    versions: Vec<Version<T>>,
}

impl<T: PartialEq> ValueHistory<T> {
    /// `commits` are the parents' positions, the commit, its date and value.
    fn new(commits: Vec<(Vec<usize>, String, Timestamp, Option<T>)>) -> Self {
        let mut versions: Vec<Version<T>> = Vec::with_capacity(commits.len());
        for (parents, commit, date, value) in commits {
            let mut before: Vec<usize> = Vec::new();
            let mut ancestors = HashSet::new();
            for parent in parents {
                let version = &versions[parent];
                let nearest = if version.value.is_some() { &[parent][..] } else { &version.before };
                for &index in nearest {
                    if !before.contains(&index) {
                        before.push(index);
                    }
                }
                ancestors.insert(parent);
                ancestors.extend(&version.ancestors);
            }
            // A side that the other one goes on from is no side of its own.
            let sides = before.iter().copied().filter(|index| !before.iter().any(|&other| versions[other].ancestors.contains(index))).collect();
            versions.push(Version { commit, date, value, before: sides, ancestors });
        }
        Self { versions }
    }

    /// The change `version` made: its value is none of those before it. A
    /// merge that took over the value of one side changed nothing.
    fn change<'a>(&'a self, version: &'a Version<T>) -> Option<ValueChange<'a, T>> {
        let new = version.value.as_ref()?;
        let old: Vec<&T> = version.before.iter().filter_map(|index| self.versions[*index].value.as_ref()).collect();
        (!old.contains(&new)).then_some(ValueChange { commit: &version.commit, date: version.date, old, new })
    }

    /// Every change, newest first; the oldest one starts the ticket.
    pub fn changes(&self) -> impl Iterator<Item = ValueChange<'_, T>> {
        self.versions.iter().rev().filter_map(|version| self.change(version))
    }

    /// The versions by date, each with the value that counts from then on, or
    /// `None` when the one before still does. A change counts from its own
    /// commit. A merge settles which side's value counts on, unless the one
    /// that counts by then is from a commit outside the merge.
    pub fn timeline(&self) -> Vec<(Timestamp, Option<&T>)> {
        let mut order: Vec<usize> = (0..self.versions.len()).collect();
        order.sort_by_key(|index| self.versions[*index].date);
        let mut current: Option<usize> = None;
        let mut timeline = Vec::with_capacity(order.len());
        for index in order {
            let version = &self.versions[index];
            let settles = current.is_some_and(|current| version.ancestors.contains(&current) && self.versions[current].value != version.value);
            let counts = version.value.as_ref().filter(|_| settles || self.change(version).is_some());
            if counts.is_some() {
                current = Some(index);
            }
            timeline.push((version.date, counts));
        }
        timeline
    }
}

impl GitHistory {
    /// The history of the value `read` finds in the text of a ticket's file;
    /// versions where it finds none are passed over. Takes the ticket's
    /// commits from [`Self::list_commits_for_task`]'s list, plus the merges
    /// that decided its text.
    pub fn value_history<T: PartialEq>(
        repo_root: &Path,
        tasks_root: &Path,
        file_rel: &Path,
        read: impl Fn(&str) -> Option<T>,
    ) -> Result<ValueHistory<T>, String> {
        let TicketCommits { events, merged } = Self::ticket_commits(repo_root, tasks_root, file_rel)?;
        let text_of = |event: &FileCommitEvent| Self::show_file_at(repo_root, &event.commit, &event.path).ok();
        // The redirect a move leaves has none of the ticket's values.
        let value_of = |text: &str| crate::storage::moves::stub_target_in(text).is_none().then(|| read(text)).flatten();
        // Without commits, `merged` comes from another ticket's merge, and
        // `commit_graph` without paths would list the whole repository.
        if !merged || events.is_empty() {
            let commits = events.iter().rev().enumerate().map(|(index, event)| {
                let parents = index.checked_sub(1).into_iter().collect();
                (parents, event.commit.clone(), event.date, text_of(event).as_deref().and_then(value_of))
            });
            return Ok(ValueHistory::new(commits.collect()));
        }

        let texts: HashMap<&str, String> = events.iter().filter_map(|event| Some((event.commit.as_str(), text_of(event)?))).collect();
        let created = |text: &str| crate::storage::task::parse_task_yaml_tolerant(text).map(|task| task.created);
        let known: HashSet<String> = texts.values().filter_map(|text| created(text)).collect();
        let mut positions: HashMap<String, usize> = HashMap::new();
        let mut commits = Vec::new();
        for (commit, parents, date) in Self::commit_graph(repo_root, &events)? {
            let value = if events.iter().any(|event| event.commit == commit) {
                texts.get(commit.as_str()).and_then(|text| value_of(text))
            } else {
                // A merge, or a commit of another ticket that had the same
                // path, which was created at another time.
                Self::path_at_commit(repo_root, &events, &commit, file_rel)?
                    .and_then(|path| Self::show_file_at(repo_root, &commit, &path).ok())
                    .filter(|text| created(text).is_some_and(|created| known.contains(&created)))
                    .and_then(|text| value_of(&text))
            };
            let parents = parents.iter().filter_map(|parent| positions.get(parent).copied()).collect();
            positions.insert(commit.clone(), commits.len());
            commits.push((parents, commit, date, value));
        }
        Ok(ValueHistory::new(commits))
    }

    /// The commits that changed a path of `events`, and the merges between
    /// them, parents first: the hash, the nearest of these commits before it
    /// on each side, and the date.
    fn commit_graph(repo_root: &Path, events: &[FileCommitEvent]) -> Result<Vec<(String, Vec<String>, Timestamp)>, String> {
        let paths: HashSet<String> = events.iter().map(|event| format!(":(literal){}", Self::git_path_str(&event.path))).collect();
        let output = crate::utils::git::git_command(repo_root)
            // `--parents` makes `%P` the parents within this list.
            .args(["log", "--parents", "--date-order", "--reverse", "--pretty=format:%H%x00%P%x00%cI", "HEAD", "--"])
            .args(paths)
            .output()
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            return Err(format!("git log failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        let commit = |line: &str| {
            let mut fields = line.split('\0');
            let (commit, parents, date) = (fields.next()?, fields.next()?, fields.next()?);
            Some((commit.to_string(), parents.split_whitespace().map(str::to_string).collect(), time::parse_rfc3339(date.trim()).ok()?))
        };
        Ok(String::from_utf8_lossy(&output.stdout).lines().filter_map(commit).collect())
    }
}
