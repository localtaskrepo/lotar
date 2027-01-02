/// Scan-related helpers shared by CLI and API surfaces.

#[derive(Default, Debug, Clone)]
pub struct InlineAttrs {
    pub assignee: Option<String>,
    pub priority: Option<String>,
    pub task_type: Option<String>,
    pub effort: Option<String>,
    pub due: Option<String>,
    pub tags: Vec<String>,
    pub fields: Vec<(String, String)>,
}

/// Pure snapshot of the scanner-relevant configuration shared by the CLI and
/// API scan surfaces. Each surface keeps its own fallback when no
/// configuration can be read at all.
#[derive(Debug, Clone)]
pub struct ScanConfigSnapshot {
    pub signal_words: Vec<String>,
    pub ticket_patterns: Option<Vec<String>>,
    pub enable_ticket_words: bool,
    pub enable_mentions: bool,
    pub strip_attributes: bool,
    pub issue_type_words: Vec<String>,
}

impl ScanConfigSnapshot {
    /// CLI fallback when no configuration can be read: scanner defaults with
    /// mention tracking left enabled. `strip_attributes` is unused on this
    /// path; the CLI resolves stripping through its own project lookup.
    pub fn cli_fallback() -> Self {
        Self {
            signal_words: Vec::new(),
            ticket_patterns: None,
            enable_ticket_words: false,
            enable_mentions: true,
            strip_attributes: false,
            issue_type_words: Vec::new(),
        }
    }

    /// API service fallback when no configuration can be read: identical to
    /// the CLI fallback except attribute stripping defaults to on.
    pub fn service_fallback() -> Self {
        Self { strip_attributes: true, ..Self::cli_fallback() }
    }
}

/// Resolve the shared scanner snapshot from a configuration manager, using
/// the project override when available and the resolved root config
/// otherwise. Pure lookup: selection order matches both historical surfaces.
pub fn scan_config_from_manager(manager: &crate::config::manager::ConfigManager, project: Option<&str>) -> ScanConfigSnapshot {
    let resolved = match project {
        Some(project_name) => manager.get_project_config(project_name).unwrap_or_else(|_| manager.get_resolved_config().clone()),
        None => manager.get_resolved_config().clone(),
    };
    let issue_type_words =
        if resolved.scan_enable_ticket_words { resolved.issue_types.values.iter().map(|t| t.to_string()).collect::<Vec<_>>() } else { Vec::new() };
    ScanConfigSnapshot {
        signal_words: resolved.scan_signal_words,
        ticket_patterns: resolved.scan_ticket_patterns,
        enable_ticket_words: resolved.scan_enable_ticket_words,
        enable_mentions: resolved.scan_enable_mentions,
        strip_attributes: resolved.scan_strip_attributes,
        issue_type_words,
    }
}

/// Merge regular signal words with issue-type words, skipping
/// case-insensitive duplicates. Shared by the CLI and API scan surfaces.
pub fn merge_signal_words(signal_words: &[String], issue_type_words: &[String]) -> Vec<String> {
    let mut merged = signal_words.to_vec();
    for word in issue_type_words {
        if !merged.iter().any(|existing| crate::types::eq_letters(existing, word)) {
            merged.push(word.clone());
        }
    }
    merged
}

/// Build the quote-aware line scanner both surfaces use for comment ranges,
/// key extraction, and mention analysis. Signal words are applied only when
/// provided, matching the historical per-surface construction. `projects` are
/// the workspace's project prefixes, whose keys count whatever they look like.
pub fn configured_line_scanner(
    projects: &[String],
    ticket_patterns: Option<&[String]>,
    enable_ticket_words: bool,
    signal_words: &[String],
    issue_type_words: &[String],
) -> crate::scanner::Scanner {
    let mut scanner = crate::scanner::Scanner::new(std::path::PathBuf::from("."))
        .with_projects(projects)
        .with_ticket_detection(ticket_patterns, enable_ticket_words)
        .with_issue_type_words(issue_type_words);
    if !signal_words.is_empty() {
        scanner = scanner.with_signal_words(signal_words);
    }
    scanner
}

/// Replace a specific 1-based line in the file content and return the new
/// content. Only that line's text changes: every line keeps its own ending
/// (`\r\n` or `\n`), and a missing final newline stays missing (DEV-261).
pub fn replace_line_contents(contents: &str, line_number_1based: usize, new_line: &str) -> Option<String> {
    if line_number_1based == 0 {
        return None;
    }
    let mut out = String::with_capacity(contents.len() + new_line.len());
    let mut found = false;
    for (index, line) in contents.split_inclusive('\n').enumerate() {
        if index + 1 == line_number_1based {
            let ending = if line.ends_with("\r\n") {
                "\r\n"
            } else if line.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            out.push_str(new_line);
            out.push_str(ending);
            found = true;
        } else {
            out.push_str(line);
        }
    }
    found.then_some(out)
}

/// Strip parsed metadata blocks from a comment's text; see [`strip_comment_attributes`].
pub fn strip_bracket_attributes(text: &str) -> String {
    strip_comment_attributes(text, 0..text.len())
}

/// The comment at `range` of `line` without its parsed metadata blocks, never
/// touching the surrounding source. A removed block takes the blanks next to it
/// along: one space stays before following text or the comment's closing token,
/// none at the line's end (DEV-1772) or before a `:` or `,` the block was
/// attached to (DEV-2042). Malformed blocks and nested source
/// expressions stay verbatim.
pub(crate) fn strip_comment_attributes(line: &str, range: std::ops::Range<usize>) -> String {
    const BLANKS: [char; 2] = [' ', '\t'];
    let comment = &line[range.clone()];
    let mut out = String::with_capacity(comment.len());
    let (mut depth, mut open, mut copied) = (0usize, 0usize, 0usize);
    for (index, ch) in comment.char_indices() {
        match ch {
            '[' => {
                if depth == 0 {
                    open = index;
                }
                depth += 1;
            }
            ']' if depth > 0 => {
                depth -= 1;
                if depth > 0 || !is_metadata_block(&comment[open + 1..index]) {
                    continue;
                }
                out.push_str(&comment[copied..open]);
                let text_end = out.trim_end_matches(BLANKS).len();
                let after = &comment[index + 1..];
                let rest = after.trim_start_matches(BLANKS);
                let spaced = text_end < out.len() || rest.len() < after.len();
                out.truncate(text_end);
                let attached = [":", ",", "!:", "?:"].iter().any(|separator| after.starts_with(separator));
                if spaced && !attached && (!rest.is_empty() || range.end < line.len()) {
                    out.push(' ');
                }
                copied = comment.len() - rest.len();
            }
            _ => {}
        }
    }
    out.push_str(&comment[copied..]);
    out
}

fn is_metadata_block(value: &str) -> bool {
    let mut tags = false;
    value.split(',').all(|part| {
        if let Some((key, value)) = part.split_once('=') {
            tags = ["tag", "tags"].iter().any(|name| key.trim().eq_ignore_ascii_case(name));
            !key.trim().is_empty()
                && key.trim().chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                && !value.trim().is_empty()
                && !value.contains(['[', ']'])
        } else {
            tags && !part.trim().is_empty() && !part.contains(['[', ']'])
        }
    })
}

/// Split a code reference into its path and the anchor that names its lines:
/// the part after the last `#`. A `#` before a folder separator belongs to the
/// path, so `C#/Program.cs` has no anchor (DEV-2430).
pub fn split_code_reference(code: &str) -> (&str, Option<&str>) {
    match code.rsplit_once('#') {
        Some((path, anchor)) if !anchor.contains(['/', '\\']) => (path, Some(anchor)),
        _ => (code, None),
    }
}

/// What [`refresh_code_reference`] did to a ticket's references.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CodeReferenceRefresh {
    pub changed: bool,
    /// Each anchor that moved: its old and its new place.
    pub moved: Vec<(String, String)>,
}

/// Refresh only stale anchors in this source file. Preserve live repeated hits and
/// all metadata on mixed reference entries, including when anchors converge.
/// `mentions` are those in `code_ref`'s file.
pub fn refresh_code_reference(
    references: &mut Vec<crate::types::ReferenceEntry>,
    code_ref: &str,
    mentions: &crate::scanner::KeyMentions,
    history: &[crate::types::TaskChangeLogEntry],
) -> CodeReferenceRefresh {
    let (file, _) = split_code_reference(code_ref);
    let mut occupied: std::collections::HashSet<String> = references.iter().filter_map(|reference| reference.code.clone()).collect();
    let mut replacements = std::collections::HashMap::new();
    let mut refresh = CodeReferenceRefresh::default();
    for reference in references.iter_mut() {
        if let Some(code) = reference.code.as_ref()
            && let (path, Some(anchor)) = split_code_reference(code)
            && path == file
            && let Ok(old_line) = anchor.parse::<usize>()
            && code != code_ref
            && !mentions.read.contains(&old_line)
            // References a person attached on purpose stay where they point.
            && !is_user_attached(history, code)
        {
            // Do not collapse a moved mention into an already-live anchor.
            // Mixed entries sharing one old anchor must relocate together.
            let target = replacements.entry(code.clone()).or_insert_with(|| {
                let at = |line: usize| format!("{file}#{line}");
                match mentions.free_target(old_line, |line| occupied.contains(&at(line))) {
                    Some(line) => Some(at(line)),
                    None => mentions.unread.is_empty().then(|| code_ref.to_string()),
                }
            });
            // Its comment may be in the part scan could not read: it stays.
            let Some(replacement) = target.clone() else {
                continue;
            };
            occupied.insert(replacement.clone());
            let step = (code.clone(), replacement.clone());
            // Mixed entries may share the anchor; it moves once.
            if !refresh.moved.contains(&step) {
                refresh.moved.push(step);
            }
            reference.code = Some(replacement);
            refresh.changed = true;
        }
    }
    if !references.iter().any(|r| r.code.as_deref() == Some(code_ref)) {
        references.push(crate::types::ReferenceEntry { code: Some(code_ref.to_string()), ..Default::default() });
        refresh.changed = true;
    }
    if dedupe_code_references(references) {
        refresh.changed = true;
    }
    refresh
}

/// Drop plain code references (nothing but `code`) that repeat an earlier
/// plain one. Entries that carry more data are never touched, nor is a
/// plain anchor that shares its line with such an entry. Returns whether
/// anything was removed.
pub fn dedupe_code_references(references: &mut Vec<crate::types::ReferenceEntry>) -> bool {
    let bare = |r: &crate::types::ReferenceEntry| crate::types::ReferenceEntry { code: None, ..r.clone() } == crate::types::ReferenceEntry::default();
    let mut seen = std::collections::HashSet::new();
    let before = references.len();
    references.retain(|r| match r.code.as_deref() {
        Some(code) if bare(r) => seen.insert(code.to_string()),
        _ => true,
    });
    references.len() != before
}

/// Whether a code reference was attached by a person rather than by scan.
/// Scan only ever writes single-line `path#N` anchors and records no history
/// for them, while explicit attachments (CLI, REST, MCP, UI) record a
/// `reference_added` entry. Path-only and ranged references (`path#A-B`)
/// therefore always count as user-attached.
pub fn is_user_attached(history: &[crate::types::TaskChangeLogEntry], code_ref: &str) -> bool {
    let (_, Some(anchor)) = split_code_reference(code_ref) else {
        return true;
    };
    if anchor.parse::<usize>().is_err() {
        return true;
    }
    let recorded = format!("code:{code_ref}");
    history.iter().any(|entry| entry.changes.iter().any(|change| change.field == "reference_added" && change.new.as_deref() == Some(recorded.as_str())))
}

/// Validate without changing the source. Reject symlinks rather than replacing
/// their directory entry, and honor read-only source permissions even with rename.
pub fn validate_source_write(path: &std::path::Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.file_type().is_file() || metadata.permissions().readonly() {
        return Err(format!("Source is not a writable regular file: {}", path.display()));
    }
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    if std::fs::metadata(parent).map_err(|e| e.to_string())?.permissions().readonly() {
        return Err(format!("Source directory is read-only: {}", parent.display()));
    }
    std::fs::OpenOptions::new().write(true).open(path).map_err(|e| format!("Cannot prepare source write: {e}"))?;
    Ok(())
}

pub fn write_source(path: &std::path::Path, expected: &str, updated: &str) -> Result<(), String> {
    write_source_with_prepared(path, expected, updated, || Ok(()))
}

#[cfg(unix)]
#[doc(hidden)]
pub fn lock_source(path: &std::path::Path) -> Result<std::fs::File, String> {
    use std::os::unix::fs::MetadataExt;
    for _ in 0..8 {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("Cannot open source inode for locking {}: {e}", path.display()))?;
        fs2::FileExt::lock_exclusive(&file).map_err(|e| format!("Cannot exclusively lock source inode {}: {e}", path.display()))?;
        let held = file.metadata().map_err(|e| e.to_string())?;
        let current = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if current.file_type().is_file() && held.dev() == current.dev() && held.ino() == current.ino() {
            return Ok(file);
        }
        // Another writer renamed while we waited on the old inode. Reopen and
        // lock the current inode; never compare/write under a stale inode lock.
    }
    Err("Source repeatedly replaced while acquiring its lock".to_string())
}

#[cfg(not(unix))]
#[doc(hidden)]
pub fn lock_source(path: &std::path::Path) -> Result<std::fs::File, String> {
    // Stable per-path locks avoid relying on unavailable portable inode IDs.
    // Never unlink locks because another process may already be waiting on one.
    let canonical = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let lock_dir = dirs::cache_dir().ok_or("No user cache directory for source locks")?.join("lotar/source-locks");
    std::fs::create_dir_all(&lock_dir).map_err(|e| e.to_string())?;
    let lock_path = lock_dir.join(format!("{}.lock", blake3::hash(canonical.as_os_str().as_encoded_bytes()).to_hex()));
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(lock_path).map_err(|e| e.to_string())?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|e| e.to_string())?;
    Ok(lock)
}

#[doc(hidden)]
pub fn write_source_with_prepared(path: &std::path::Path, expected: &str, updated: &str, prepared: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    validate_source_write(path)?;
    let canonical = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let permissions = std::fs::metadata(path).map_err(|e| e.to_string())?.permissions();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let staged = parent.join(format!(".lotar-scan-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|e| format!("Cannot reserve source replacement {}: {e}", staged.display()))?;
    let result = (|| -> Result<(), String> {
        crate::storage::safety::atomic_write_file(&staged, updated).map_err(|e| format!("Cannot prepare source replacement {}: {e}", staged.display()))?;
        std::fs::set_permissions(&staged, permissions).map_err(|e| format!("Cannot preserve source replacement permissions {}: {e}", staged.display()))?;
        prepared()?;
        let _source_lock = lock_source(path)?;
        // Keep the replacement inode locked across rename too, so writers
        // opening the new source cannot enter until this commit finishes.
        #[cfg(unix)]
        let _replacement_lock = lock_source(&staged)?;
        validate_source_write(path)?;
        if std::fs::canonicalize(path).map_err(|e| e.to_string())? != canonical || std::fs::read_to_string(path).map_err(|e| e.to_string())? != expected {
            return Err(format!("Source changed while scanning: {}", path.display()));
        }
        // Cooperating scans are serialized. Non-locking editors still have a
        // small race between this comparison and rename; this is not an OS CAS.
        std::fs::rename(&staged, path).map_err(|e| format!("Cannot publish source replacement {}: {e}", path.display()))
    })();
    let _ = std::fs::remove_file(&staged);
    result
}

/// Parse inline bracket attributes like [key=value] and map them to AddArgs fields.
/// Recognized keys (case-insensitive): assignee, priority, tags|tag, due|due_date,
/// type, effort. Unknown keys go into fields Vec.
pub fn parse_inline_attributes(line: &str) -> InlineAttrs {
    let mut attrs = Vec::new();
    // Collect top-level bracket contents
    let mut current = String::new();
    let mut depth = 0usize;
    for ch in line.chars() {
        match ch {
            '[' => {
                depth += 1;
                if depth == 1 {
                    current.clear();
                } else {
                    // nested, include the bracket content but we'll ignore for parsing simplicity
                    current.push('[');
                }
            }
            ']' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        if is_metadata_block(&current) {
                            attrs.push(current.trim().to_string());
                        }
                        current.clear();
                        continue;
                    } else {
                        current.push(']');
                    }
                }
            }
            c => {
                if depth > 0 {
                    current.push(c);
                }
            }
        }
    }

    let mut out = InlineAttrs::default();
    for a in attrs {
        // Allow comma-separated pairs within a single [ ... ]. A part without a key
        // is one more value of the key before it; is_metadata_block allows that
        // only after tag or tags.
        let mut key = String::new();
        for part in a.split(',') {
            let value = match part.split_once('=') {
                Some((k, value)) => {
                    key = k.trim().to_lowercase();
                    value
                }
                None => part,
            };
            let v = value.trim().to_string();
            match key.as_str() {
                "assignee" | "assign" => out.assignee = Some(v),
                "priority" => out.priority = Some(v),
                "type" => out.task_type = Some(v),
                "effort" => out.effort = Some(v),
                "due" | "due_date" => out.due = Some(v),
                "tag" => out.tags.push(v),
                "tags" => out.tags.extend(v.split_whitespace().map(str::to_string)),
                // ticket indicates an existing key; ignore here (handled elsewhere)
                "ticket" => {}
                _ => out.fields.push((key.clone(), v)),
            }
        }
    }
    out
}
