//! Rewrite only the changed keys of a hand-written config file (DEV-407,
//! DEV-811) or automation file (DEV-1587): comments, key order, spelling and
//! the formatting of every other key survive LoTaR's own writes.

use serde_yaml_ng::{Mapping, Value};

/// `existing` with the values that differ between the canonical renderings
/// `old` (of `existing`) and `new` patched in. `None` when a change can't be
/// patched in, a field ends up spelled twice, or `verify` rejects the text:
/// the caller then writes canonical YAML.
pub(crate) fn patch(existing: &str, old: &str, new: &str, verify: impl Fn(&str) -> bool) -> Option<String> {
    let before = crate::config::normalization::expand_dotted_keys(serde_yaml_ng::from_str(existing).ok()?).ok()?;
    let (text, changes) = patch_changes(existing, old, new, |path, root| as_spelled(&before, path, root))?;
    let raw = crate::config::normalization::expand_dotted_keys(serde_yaml_ng::from_str(&text).ok()?).ok()?;
    if changes.iter().any(|path| spelled_twice(&raw, path)) {
        return None;
    }
    verify(&text).then_some(text)
}

/// [`patch`] for a file whose keys have one spelling each, such as an
/// automation file.
pub fn patch_keys(existing: &str, old: &str, new: &str, verify: impl Fn(&str) -> bool) -> Option<String> {
    let (text, _) = patch_changes(existing, old, new, |path, _| path.to_vec())?;
    verify(&text).then_some(text)
}

/// The patched text and the paths that changed. `spelled` gives the path a
/// changed value is written at, and puts the value there in the new root.
fn patch_changes(existing: &str, old: &str, new: &str, spelled: impl Fn(&[String], &mut Mapping) -> Vec<String>) -> Option<(String, Vec<Vec<String>>)> {
    let mut new_root = canonical_mapping(new)?;
    let mut changes = Vec::new();
    diff(&canonical_mapping(old)?, &new_root, &mut Vec::new(), &mut changes)?;
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let written: Vec<_> = changes.iter().map(|path| spelled(path, &mut new_root)).collect();
    for path in &written {
        apply(&mut lines, path, &new_root, 0);
    }
    Some((join_lines(&lines, existing), changes))
}

/// The lines as a text that ends in a line break when `existing` does.
fn join_lines(lines: &[String], existing: &str) -> String {
    let mut text = lines.join("\n");
    if !text.is_empty() && (existing.is_empty() || existing.ends_with('\n')) {
        text.push('\n');
    }
    text
}

/// `existing` with the block list of mappings at `path` changed from the
/// items `old` to `new` (DEV-1587). An item that stays keeps its lines and the
/// comments above it, also when it moves; a changed one is patched key by key,
/// or rendered anew when the patched text isn't `new[index]` by
/// `reads_as(text, index)`. Items that use another item's YAML anchor are
/// rendered anew only when the list, checked by `verify`, needs it. A removed
/// item takes the comment directly above it along; comments set off by a blank
/// line stay. `None` when the list isn't written as a block, or is empty before
/// or after.
pub fn patch_items(
    existing: &str,
    path: &[&str],
    old: &[Value],
    new: &[Value],
    reads_as: impl Fn(&str, usize) -> bool,
    verify: impl Fn(&str) -> bool,
) -> Option<String> {
    let lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let (start, end, dash) = find_items(&lines, path)?;
    let (mut items, tail) = split_items(&lines[start..end], dash);
    if new.is_empty() || items.len() != old.len() {
        return None;
    }
    let pairs = pair_items(old, new);
    let mut stray = Vec::new();
    for (index, item) in items.iter_mut().enumerate() {
        if pairs.contains(&Some(index)) {
            item.above.splice(0..0, std::mem::take(&mut stray));
        } else {
            let own = item.above.iter().rposition(|line| line.trim().is_empty()).map_or(0, |blank| blank + 1);
            item.above.truncate(own);
            if item.above.iter().any(|line| !line.trim().is_empty()) {
                stray.append(&mut item.above);
            }
        }
    }
    let pad = " ".repeat(dash);
    let render = |value: &Value| -> Vec<String> { yaml_lines(&Value::Sequence(vec![value.clone()])).into_iter().map(|line| format!("{pad}{line}")).collect() };
    // Each new item's lines edited in place, and whether they changed.
    let edited: Vec<(Option<Vec<String>>, bool)> = new
        .iter()
        .zip(&pairs)
        .map(|(value, from)| match from {
            Some(from) if old[*from] == *value => (Some(items[*from].body.clone()), false),
            Some(from) => (patch_item(&items[*from].body, dash, &old[*from], value), true),
            None => (None, true),
        })
        .collect();
    // First trust every edit, then only the changed items that read right by
    // themselves, then only such items at all (no anchors between items).
    [(false, false), (true, false), (true, true)].into_iter().find_map(|(check_changed, check_kept)| {
        let mut out = Vec::new();
        for (index, (body, changed)) in edited.iter().enumerate() {
            if let Some(from) = pairs[index] {
                out.extend(items[from].above.iter().cloned());
            }
            let check = if *changed { check_changed } else { check_kept };
            let body = body.as_ref().filter(|body| !check || reads_as(&body.join("\n"), index));
            out.extend(body.cloned().unwrap_or_else(|| render(&new[index])));
        }
        let all: Vec<String> = [&lines[..start], &out, &stray, &tail, &lines[end..]].concat();
        Some(join_lines(&all, existing)).filter(|text| verify(text))
    })
}

/// One item of a block list: the comment and blank lines above it, and its
/// own lines.
#[derive(Default)]
struct Item {
    above: Vec<String>,
    body: Vec<String>,
}

/// The lines `start..end` below the key at `path` and the indent of the
/// `- ` items there.
fn find_items(lines: &[String], path: &[&str]) -> Option<(usize, usize, usize)> {
    let (mut start, mut end, mut indent) = (0, lines.len(), 0);
    for (depth, key) in path.iter().enumerate() {
        let entry = find_entry(lines, start, end, indent, key)?;
        if !entry.value.is_empty() {
            return None;
        }
        if depth + 1 < path.len() {
            indent = child_indent(lines, &entry, indent)?;
        }
        (start, end) = (entry.line + 1, entry.end);
    }
    let first = lines[start..end].iter().find(|line| is_content(line)).filter(|line| line.trim_start().starts_with('-'))?;
    let dash = leading_spaces(first);
    // A `#` line that ends the last item's block text belongs to it.
    let more = lines[end..].iter().take_while(|line| !is_content(line)).collect::<Vec<_>>();
    end += more.iter().rposition(|line| !line.trim().is_empty() && leading_spaces(line) > dash).map_or(0, |last| last + 1);
    Some((start, end, dash))
}

/// The items, and the comment lines after the last one.
fn split_items(lines: &[String], dash: usize) -> (Vec<Item>, Vec<String>) {
    let mut items: Vec<Item> = Vec::new();
    let mut above = Vec::new();
    for line in lines {
        let starts = leading_spaces(line) == dash && line[dash..].strip_prefix('-').is_some_and(|rest| rest.is_empty() || rest.starts_with(' '));
        if starts {
            items.push(Item { above: std::mem::take(&mut above), body: vec![line.clone()] });
        } else if line.trim().is_empty() || (!is_content(line) && leading_spaces(line) <= dash) {
            above.push(line.clone());
        } else if let Some(item) = items.last_mut() {
            item.body.append(&mut above);
            item.body.push(line.clone());
        } else {
            above.push(line.clone());
        }
    }
    (items, above)
}

/// For each new item the old one it comes from: the same value, else the same
/// `name`, else, in a list of the same length, the item at its place.
fn pair_items(old: &[Value], new: &[Value]) -> Vec<Option<usize>> {
    let mut pairs = vec![None; new.len()];
    let mut pair = |matches: &dyn Fn(usize, usize) -> bool| {
        for index in 0..new.len() {
            if pairs[index].is_none() {
                pairs[index] = (0..old.len()).find(|from| !pairs.contains(&Some(*from)) && matches(*from, index));
            }
        }
    };
    pair(&|from, index| old[from] == new[index]);
    pair(&|from, index| old[from].get("name").is_some_and(|name| new[index].get("name") == Some(name)));
    pair(&|from, index| old.len() == new.len() && from == index);
    pairs
}

/// The lines of one `- key: value` item with its changed keys patched in.
fn patch_item(body: &[String], dash: usize, old: &Value, new: &Value) -> Option<Vec<String>> {
    let new_root = new.as_mapping()?;
    let mut changes = Vec::new();
    diff(old.as_mapping()?, new_root, &mut Vec::new(), &mut changes)?;
    let mut lines = body.to_vec();
    lines.first_mut()?.replace_range(dash..=dash, " ");
    let indent = leading_spaces(lines.iter().find(|line| is_content(line))?);
    for path in &changes {
        apply(&mut lines, path, new_root, indent);
    }
    let first = lines.iter_mut().find(|line| is_content(line)).filter(|line| leading_spaces(line) > dash)?;
    first.replace_range(dash..=dash, "-");
    Some(lines)
}

fn canonical_mapping(yaml: &str) -> Option<Mapping> {
    match serde_yaml_ng::from_str(yaml).ok()? {
        Value::Mapping(map) => Some(map),
        Value::Null => Some(Mapping::new()),
        _ => None,
    }
}

/// Paths of the values that differ, descending into mappings both sides have.
fn diff(old: &Mapping, new: &Mapping, path: &mut Vec<String>, out: &mut Vec<Vec<String>>) -> Option<()> {
    for key in old.keys().chain(new.keys().filter(|key| !old.contains_key(*key))) {
        let (before, after) = (old.get(key), new.get(key));
        if before == after {
            continue;
        }
        path.push(key.as_str()?.to_string());
        match (before, after) {
            (Some(Value::Mapping(before)), Some(Value::Mapping(after))) => diff(before, after, path, out)?,
            _ => out.push(path.clone()),
        }
        path.pop();
    }
    Some(())
}

/// The path of a changed value as the file `raw` spells its field, such as
/// `default.members` for `members` (DEV-2293): `path` itself unless the file
/// has the field only under another alias.
fn as_spelled(raw: &Value, path: &[String], root: &mut Mapping) -> Vec<String> {
    let has = |spelling: &str| spelling.split('.').try_fold(raw, |value, part| value.get(part)).is_some();
    for len in 1..=path.len() {
        let canonical = path[..len].join(".");
        let Some(flat) = crate::config::fields::flat_for_alias(&canonical) else {
            continue;
        };
        if has(&canonical) || has(flat) {
            break;
        }
        let other = crate::config::fields::alias_paths().find(|(alias, field)| *field == flat && has(alias));
        if let Some((alias, _)) = other {
            if let Some(value) = lookup(root, &path[..len]).cloned() {
                crate::config::normalization::insert_at(root, alias, value);
            }
            return alias.split('.').map(str::to_string).chain(path[len..].iter().cloned()).collect();
        }
    }
    path.to_vec()
}

/// Whether a config field the change touches is set under two spellings
/// (say flat `tags` and nested `issue.tags`), which the patch must not leave.
fn spelled_twice(raw: &Value, path: &[String]) -> bool {
    (1..=path.len()).any(|len| {
        crate::config::fields::flat_for_alias(&path[..len].join(".")).is_some_and(|flat| {
            let aliases = crate::config::fields::alias_paths().filter(|(alias, field)| *field == flat && *alias != flat).map(|(alias, _)| alias);
            std::iter::once(flat).chain(aliases).filter(|spelling| spelling.split('.').try_fold(raw, |value, part| value.get(part)).is_some()).count() > 1
        })
    })
}

fn lookup<'a>(root: &'a Mapping, path: &[String]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    rest.iter().try_fold(root.get(first.as_str())?, |value, part| value.get(part.as_str()))
}

/// One `key: value` entry of the file: its lines `line..end`, the key without
/// quotes, where in its line the value starts, the inline value and the
/// comment after it.
struct Entry {
    line: usize,
    end: usize,
    key: String,
    value_at: usize,
    value: String,
    comment: Option<String>,
}

/// Write the new value at `path` (or remove it) into the lines of a mapping
/// whose keys stand at `base`. The key is changed where the file has it;
/// otherwise the path is looked up level by level, also in dotted
/// (`issue.types:`) and, at the top, flat (`issue_types:`) spellings, and a
/// missing key is appended to the end of its parent block.
fn apply(lines: &mut Vec<String>, path: &[String], root: &Mapping, base: usize) {
    if let Some((entry, indent)) = locate(lines, path, (0, lines.len()), base, base == 0) {
        let replacement = lookup(root, path).map(|value| replace(lines, &entry, indent, value)).unwrap_or_default();
        lines.splice(entry.line..entry.end, replacement);
        return;
    }
    let (mut start, mut end, mut indent, mut depth) = (0, lines.len(), base, 0);
    while depth < path.len() {
        let found = (depth..path.len())
            .find_map(|last| find_spelled(lines, (start, end), indent, &path[depth..=last], depth == 0 && base == 0).map(|entry| (last, entry)));
        let Some((last, entry)) = found else {
            if let Some(value) = lookup(root, &path[..=depth]) {
                let at = without_trailing_blanks(lines, start, end);
                lines.splice(at..at, render(&path[depth], value, indent));
                return;
            }
            // A removed section may be spelled as dotted keys (`default.assignee:`).
            let prefix = format!("{}.", path[depth]);
            while let Some(entry) = (start..end).find_map(|index| {
                let line = &lines[index];
                let key = line.get(indent..).filter(|_| leading_spaces(line) == indent && line[indent..].starts_with(&prefix))?.split(':').next()?;
                find_entry(lines, index, end, indent, key)
            }) {
                end -= entry.end - entry.line;
                lines.drain(entry.line..entry.end);
            }
            return;
        };
        let Some(value) = lookup(root, &path[..=last]) else {
            lines.drain(entry.line..entry.end);
            return;
        };
        if last + 1 < path.len()
            && value.is_mapping()
            && let Some(child) = child_indent(lines, &entry, indent)
        {
            (start, end, indent, depth) = (entry.line + 1, entry.end, child, last + 1);
            continue;
        }
        if let Some(value) = lookup(root, path)
            && let Some(edited) = edit_flow_entry(lines, &entry, &path[last + 1..], value)
        {
            lines.splice(entry.line..entry.end, edited);
            return;
        }
        let replacement = replace(lines, &entry, indent, value);
        lines.splice(entry.line..entry.end, replacement);
        return;
    }
}

/// The entry for the whole `path`, however its keys are split over sections
/// and dotted keys, and its indent. A section that lacks the key doesn't hide
/// a dotted key beside it.
fn locate(lines: &[String], path: &[String], (start, end): (usize, usize), indent: usize, top: bool) -> Option<(Entry, usize)> {
    (0..path.len()).rev().find_map(|last| {
        let entry = find_spelled(lines, (start, end), indent, &path[..=last], top)?;
        if last + 1 == path.len() {
            return Some((entry, indent));
        }
        let child = child_indent(lines, &entry, indent)?;
        locate(lines, &path[last + 1..], (entry.line + 1, entry.end), child, false)
    })
}

/// The entry with the dotted key `path`, at the `top` also under its flat name.
fn find_spelled(lines: &[String], (start, end): (usize, usize), indent: usize, path: &[String], top: bool) -> Option<Entry> {
    let dotted = path.join(".");
    find_entry(lines, start, end, indent, &dotted).or_else(|| {
        let flat = crate::config::fields::flat_for_alias(&dotted).filter(|_| top)?;
        find_entry(lines, start, end, indent, flat)
    })
}

fn leading_spaces(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_content(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && !trimmed.starts_with('#')
}

fn without_trailing_blanks(lines: &[String], start: usize, mut end: usize) -> usize {
    while end > start && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    end
}

fn find_entry(lines: &[String], start: usize, end: usize, indent: usize, key: &str) -> Option<Entry> {
    let rest_of = |line: &str| after_key(line.get(indent..)?, key).map(str::to_string);
    let (line, rest) =
        (start..end).find_map(|index| (leading_spaces(&lines[index]) == indent).then(|| rest_of(&lines[index])).flatten().map(|rest| (index, rest)))?;
    // The entry runs over comment and blank lines at any indent, deeper
    // lines, and `- item` lines and closing brackets at its own indent; the
    // comments after its last content line belong to the next key.
    let mut stop = line + 1;
    while stop < end {
        let next = &lines[stop];
        let spaces = leading_spaces(next);
        if !is_content(next) || spaces > indent || next[spaces..].starts_with([']', '}']) || (spaces == indent && next[indent..].starts_with('-')) {
            stop += 1;
        } else {
            break;
        }
    }
    while stop > line + 1 && !is_content(&lines[stop - 1]) {
        stop -= 1;
    }
    let value_at = lines[line].len() - rest.len();
    let (value, comment) = split_comment(&rest);
    // A flow value ends with its bracket, at whatever indent its lines are.
    if value.is_empty() || value.starts_with(['[', '{']) {
        let text = lines[line..end].join("\n");
        if let Some((_, close)) = flow_start(&text, value_at).and_then(|open| flow_items(&text, open)) {
            stop = line + 1 + text[..close].matches('\n').count();
        }
    }
    if value.starts_with(['|', '>']) {
        // `#` lines at the end of a block text are part of it.
        let more = lines[stop..].iter().take_while(|line| !is_content(line)).collect::<Vec<_>>();
        stop += more.iter().rposition(|line| !line.trim().is_empty() && leading_spaces(line) > indent).map_or(0, |last| last + 1);
    }
    Some(Entry { line, end: stop, key: key.to_string(), value_at, value, comment })
}

/// The text after `key:`, the key plain or quoted.
fn after_key<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let rest =
        ["", "\"", "'"].iter().find_map(|quote| text.strip_prefix(quote)?.strip_prefix(key)?.strip_prefix(quote)?.trim_start_matches(' ').strip_prefix(':'))?;
    rest.chars().next().is_none_or(char::is_whitespace).then_some(rest)
}

/// The indent of a block mapping's keys, `None` when the entry's value is
/// written inline or as a sequence.
fn child_indent(lines: &[String], entry: &Entry, indent: usize) -> Option<usize> {
    if !entry.value.is_empty() {
        return None;
    }
    match lines[entry.line + 1..entry.end].iter().find(|line| is_content(line)) {
        None => Some(indent + 2),
        Some(line) if line.trim_start().starts_with(['-', '[', '{']) => None,
        Some(line) => Some(leading_spaces(line)),
    }
}

/// The entry's new lines: a block keeps its key line (and comment) and item
/// indent, a flow list stays a flow list, a scalar keeps its comment.
fn replace(lines: &[String], entry: &Entry, indent: usize, value: &Value) -> Vec<String> {
    if let Some(edited) = edit_flow_entry(lines, entry, &[], value) {
        return edited;
    }
    let block_value = match value {
        Value::Sequence(items) => !items.is_empty(),
        Value::Mapping(map) => !map.is_empty(),
        _ => false,
    };
    if entry.value.is_empty() && block_value {
        if let Some(kept) = edit_scalar_items(lines, entry, value) {
            return kept;
        }
        let first = lines[entry.line + 1..entry.end].iter().find(|line| is_content(line));
        let body = match (value, first) {
            (Value::Mapping(_), Some(line)) if !line.trim_start().starts_with('-') => leading_spaces(line),
            (Value::Mapping(_), _) => indent + 2,
            (_, Some(line)) => leading_spaces(line),
            (_, None) => indent,
        };
        let pad = " ".repeat(body);
        return std::iter::once(lines[entry.line].clone()).chain(yaml_lines(value).into_iter().map(|line| format!("{pad}{line}"))).collect();
    }
    let comment = entry.comment.as_ref().map(|comment| format!(" {comment}")).unwrap_or_default();
    if entry.value.starts_with('[')
        && let Some(flow) = flow_sequence(value)
    {
        return vec![format!("{}{}: {flow}{comment}", " ".repeat(indent), entry.key)];
    }
    let mut out = render(&entry.key, value, indent);
    if let Some(first) = out.first_mut() {
        first.push_str(&comment);
    }
    out
}

/// A block list of one-line scalar items that only loses and gains items: its
/// remaining lines stay as written, with the comments between them. A new item
/// follows the one it comes after in `value`.
fn edit_scalar_items(lines: &[String], entry: &Entry, value: &Value) -> Option<Vec<String>> {
    let Value::Sequence(new_items) = value else {
        return None;
    };
    let body = &lines[entry.line + 1..entry.end];
    let mut items = Vec::new();
    for (index, line) in body.iter().enumerate().filter(|(_, line)| is_content(line)) {
        let item = line.trim_start().strip_prefix('-').filter(|rest| rest.is_empty() || rest.starts_with(' '))?;
        let item: Value = serde_yaml_ng::from_str(&split_comment(item).0).ok()?;
        if item.is_mapping() || item.is_sequence() {
            return None;
        }
        items.push((index, leading_spaces(line), item));
    }
    let kept: Vec<&Value> = items.iter().map(|(_, _, item)| item).filter(|item| new_items.contains(item)).collect();
    let stays = |item: &Value| kept.contains(&item);
    if kept.is_empty() || !new_items.iter().filter(|item| stays(item)).eq(kept.iter().copied()) {
        return None;
    }
    let pad = " ".repeat(items.first()?.1);
    let mut added = new_items.iter().peekable();
    let mut take_new = |out: &mut Vec<String>| {
        while let Some(item) = added.next_if(|item| !stays(item)) {
            out.extend(yaml_lines(&Value::Sequence(vec![item.clone()])).into_iter().map(|line| format!("{pad}{line}")));
        }
        added.next();
    };
    let mut out = vec![lines[entry.line].clone()];
    let mut first = true;
    for (index, line) in body.iter().enumerate() {
        match items.iter().find(|(at, _, _)| *at == index) {
            Some((_, _, item)) if stays(item) => {
                if std::mem::take(&mut first) {
                    take_new(&mut out);
                }
                out.push(line.clone());
                take_new(&mut out);
            }
            Some(_) => {}
            None => out.push(line.clone()),
        }
    }
    Some(out)
}

/// The entry's lines with the new items of the flow list at `path` below it
/// added; everything else stays as written. `None` when there is no such
/// list, or it changes in another way.
fn edit_flow_entry(lines: &[String], entry: &Entry, path: &[String], value: &Value) -> Option<Vec<String>> {
    let text = lines[entry.line..entry.end].join("\n");
    let edited = add_flow_items(&text, flow_start(&text, entry.value_at)?, path, value.as_sequence()?)?;
    Some(edited.split('\n').map(str::to_string).collect())
}

/// Where the flow list or mapping starts that is the value at `from`, after
/// blanks and comments.
fn flow_start(text: &str, from: usize) -> Option<usize> {
    let mut at = from;
    loop {
        let rest = text[at..].trim_start();
        at = text.len() - rest.len();
        if !rest.starts_with('#') {
            return rest.starts_with(['[', '{']).then_some(at);
        }
        at += rest.find('\n')?;
    }
}

/// Where each item of the flow list or mapping opened at `open` starts and
/// ends, without the blanks and comments around it, and where it closes.
fn flow_items(text: &str, open: usize) -> Option<(Vec<(usize, usize)>, usize)> {
    let mut items = Vec::new();
    let mut item: Option<(usize, usize)> = None;
    let (mut depth, mut quote, mut escaped, mut comment, mut previous) = (0_usize, None, false, false, ' ');
    for (at, c) in text.char_indices().skip_while(|(at, _)| *at <= open) {
        if comment {
            comment = c != '\n';
            previous = c;
            continue;
        }
        let after_separator = previous.is_whitespace() || matches!(previous, '[' | '{' | ',');
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '#' && after_separator => {
                comment = true;
                continue;
            }
            None if matches!(c, '\'' | '"') && after_separator => quote = Some(c),
            None if matches!(c, '[' | '{') => depth += 1,
            None if matches!(c, ']' | '}') && depth == 0 => {
                items.extend(item);
                return Some((items, at));
            }
            None if matches!(c, ']' | '}') => depth -= 1,
            None if c == ',' && depth == 0 => {
                items.push(item.take()?);
                previous = c;
                continue;
            }
            None => {}
        }
        if !c.is_whitespace() {
            item = Some((item.map_or(at, |(start, _)| start), at + c.len_utf8()));
        }
        previous = c;
    }
    None
}

/// `text` with the items that `new` has more than the flow list at `path`
/// below `open`. A new item follows the one it comes after in `new`, on a line
/// of its own when that one ends its line.
fn add_flow_items(text: &str, open: usize, path: &[String], new: &[Value]) -> Option<String> {
    let (items, _) = flow_items(text, open)?;
    if !path.is_empty() {
        return items.iter().filter(|_| text[open..].starts_with('{')).find_map(|&(start, end)| {
            (0..path.len()).find_map(|last| {
                let rest = after_key(&text[start..end], &path[..=last].join("."))?;
                add_flow_items(text, flow_start(text, end - rest.len())?, &path[last + 1..], new)
            })
        });
    }
    if items.is_empty() || !text[open..].starts_with('[') {
        return None;
    }
    // The new items before the first old one, then those after each old one.
    let mut added: Vec<Vec<String>> = vec![Vec::new()];
    for value in new {
        let old = items.get(added.len() - 1).map(|&(start, end)| serde_yaml_ng::from_str::<Value>(&text[start..end])).transpose().ok()?;
        if old.as_ref() == Some(value) {
            added.push(Vec::new());
        } else {
            added.last_mut()?.push(flow_scalar(value)?);
        }
    }
    if added.len() != items.len() + 1 {
        return None;
    }
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |line| line + 1);
    // The blanks before an item that starts its line.
    let pad_of = |&(start, _): &(usize, usize)| Some(&text[line_start(start)..start]).filter(|pad| pad.trim().is_empty());
    let mut inserts: Vec<(usize, String)> = Vec::new();
    let first = items.first()?;
    let separator = pad_of(first).map_or_else(|| ", ".to_string(), |pad| format!(",\n{pad}"));
    inserts.push((first.0, added[0].iter().map(|name| format!("{name}{separator}")).collect()));
    for (index, item) in items.iter().enumerate() {
        let names = &added[index + 1];
        if names.is_empty() {
            continue;
        }
        let (next, line_end) = (items.get(index + 1), text[item.1..].find('\n').map(|end| item.1 + end));
        let tail = text[item.1..line_end.unwrap_or(text.len())].trim_start();
        let after_comma = tail.strip_prefix(',');
        let rest = after_comma.unwrap_or(tail).trim_start();
        match line_end {
            Some(line_end) if (rest.is_empty() || rest.starts_with('#')) && (after_comma.is_some() || next.is_none()) => {
                let own = text[line_start(open)..].len() - text[line_start(open)..].trim_start_matches(' ').len() + 2;
                let pad = next.and_then(pad_of).or_else(|| pad_of(item)).map_or_else(|| " ".repeat(own), str::to_string);
                let comma = if after_comma.is_some() { "," } else { "" };
                if after_comma.is_none() {
                    inserts.push((item.1, ",".to_string()));
                }
                inserts.push((line_end, format!("\n{pad}{}{comma}", names.join(&format!(",\n{pad}")))));
            }
            _ => inserts.push((item.1, names.iter().map(|name| format!(", {name}")).collect())),
        }
    }
    let (mut out, mut done) = (String::new(), 0);
    for (at, insert) in inserts {
        out.push_str(&text[done..at]);
        out.push_str(&insert);
        done = at;
    }
    out.push_str(&text[done..]);
    Some(out)
}

/// A scalar as an item of a flow list.
fn flow_scalar(value: &Value) -> Option<String> {
    if value.is_mapping() || value.is_sequence() {
        return None;
    }
    let text = serde_yaml_ng::to_string(value).ok()?.trim_end().to_string();
    if text.contains(['\n', ',', '[', ']', '{', '}', '#']) { serde_json::to_string(value.as_str()?).ok() } else { Some(text) }
}

fn yaml_lines(value: &Value) -> Vec<String> {
    serde_yaml_ng::to_string(value).unwrap_or_default().lines().map(str::to_string).collect()
}

fn render(key: &str, value: &Value, indent: usize) -> Vec<String> {
    let mut map = Mapping::new();
    map.insert(Value::String(key.to_string()), value.clone());
    let pad = " ".repeat(indent);
    yaml_lines(&Value::Mapping(map)).into_iter().map(|line| format!("{pad}{line}")).collect()
}

/// `[a, b, c]` for a list of scalars.
fn flow_sequence(value: &Value) -> Option<String> {
    let Value::Sequence(items) = value else {
        return None;
    };
    let items = items.iter().map(flow_scalar).collect::<Option<Vec<_>>>()?;
    Some(format!("[{}]", items.join(", ")))
}

/// Split the text after `key:` into its value and a trailing `# comment`.
fn split_comment(rest: &str) -> (String, Option<String>) {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut previous = ' ';
    for (index, c) in rest.char_indices() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '#' && previous.is_whitespace() => return (rest[..index].trim().to_string(), Some(rest[index..].trim_end().to_string())),
            None if matches!(c, '\'' | '"') && (previous.is_whitespace() || matches!(previous, '[' | ',' | '{')) => quote = Some(c),
            None => {}
        }
        previous = c;
    }
    (rest.trim().to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patched(existing: &str, new: &str) -> Option<String> {
        let raw = crate::config::normalization::expand_dotted_keys(serde_yaml_ng::from_str(existing).unwrap()).unwrap();
        let old = serde_yaml_ng::to_string(&raw).unwrap();
        patch(existing, &old, new, |_| true)
    }

    #[test]
    fn a_changed_key_keeps_comments_and_other_keys() {
        let existing = "issue:\n  types:\n  - Bug\nagent:\n  worktree:\n    # why 3\n    max_parallel_jobs: 3 # owner\n    waiting_run: [cargo, clean]\n";
        let new = "issue:\n  types: [Bug, Chore]\nagent:\n  worktree:\n    max_parallel_jobs: 4\n    waiting_run: [cargo, clean]\n";
        assert_eq!(
            patched(existing, new).unwrap(),
            "issue:\n  types:\n  - Bug\n  - Chore\nagent:\n  worktree:\n    # why 3\n    max_parallel_jobs: 4 # owner\n    waiting_run: [cargo, clean]\n"
        );
    }

    #[test]
    fn a_flow_list_stays_a_flow_list_and_new_keys_join_their_block() {
        let existing = "# top\nagent:\n  worktree:\n    waiting_run: [cargo, clean] # why\n";
        let new = "agent:\n  worktree:\n    waiting_run: [cargo, clean, --workspace]\n    max_parallel_jobs: 2\ndefault:\n  assignee: alice\n";
        assert_eq!(
            patched(existing, new).unwrap(),
            "# top\nagent:\n  worktree:\n    waiting_run: [cargo, clean, --workspace] # why\n    max_parallel_jobs: 2\ndefault:\n  assignee: alice\n"
        );
    }

    #[test]
    fn dotted_keys_are_patched_and_removed_keys_dropped() {
        let existing = "# a\nissue.types: [Bug]\ndefault.assignee: bob # who\n";
        let new = "issue:\n  types: [Bug, Feature]\n";
        assert_eq!(patched(existing, new).unwrap(), "# a\nissue.types: [Bug, Feature]\n");
    }

    #[test]
    fn a_field_left_under_a_second_spelling_is_refused() {
        // `project.id` still holds the old name next to the patched `project.name`.
        let existing = "project:\n  id: Old\n  name: Old\n";
        assert_eq!(patch(existing, "project:\n  name: Old\n", "project:\n  name: New\n", |_| true), None);
    }

    #[test]
    fn a_field_under_another_spelling_is_patched_there() {
        let existing = "default: # who\n  project: CLI\n  # people\n  members:\n    - ann # lead\nissue:\n  types: [Bug]   # flow\n";
        let new = "default:\n  project: CLI\nmembers: [ann, bob]\nissue:\n  types: [Bug]\n";
        let old = "default:\n  project: CLI\nmembers: [ann]\nissue:\n  types: [Bug]\n";
        assert_eq!(
            patch(existing, old, new, |_| true).unwrap(),
            "default: # who\n  project: CLI\n  # people\n  members:\n    - ann # lead\n    - bob\nissue:\n  types: [Bug]   # flow\n"
        );
    }

    #[test]
    fn a_new_item_between_others_keeps_their_comments() {
        let existing = "members:\n  - ann # lead\n  # design\n  - zoe # part time\n";
        assert_eq!(
            patched(existing, "members: [abe, ann, bob, zoe, zora]\n").unwrap(),
            "members:\n  - abe\n  - ann # lead\n  - bob\n  # design\n  - zoe # part time\n  - zora\n"
        );
    }

    #[test]
    fn a_dotted_key_beside_its_section_is_patched_in_place() {
        let existing = "default: # who\n  project: CLI\ndefault.members: [ann] # team\n";
        assert_eq!(
            patched(existing, "default:\n  project: CLI\n  members: [ann, bob]\n").unwrap(),
            "default: # who\n  project: CLI\ndefault.members: [ann, bob] # team\n"
        );
    }

    #[test]
    fn a_new_item_joins_a_flow_list_as_it_is_written() {
        let cases = [
            ("[ann, zoe] # team", "[abe, ann, bob, zoe, zora] # team"),
            ("[ 'ann', \"zoe\", ]", "[ abe, 'ann', bob, \"zoe\", zora, ]"),
            (
                "[ # who\n  ann, # lead, first\n\n  # design\n  zoe # it's ]\n]",
                "[ # who\n  abe,\n  ann, # lead, first\n  bob,\n\n  # design\n  zoe, # it's ]\n  zora\n]",
            ),
            ("[\n  ann,\n  zoe,\n] # team", "[\n  abe,\n  ann,\n  bob,\n  zoe,\n  zora,\n] # team"),
            ("[ann # lead\n  , zoe\n  ]", "[abe, ann, bob # lead\n  , zoe,\n  zora\n  ]"),
            ("[\nann, # lead\nzoe\n]", "[\nabe,\nann, # lead\nbob,\nzoe,\nzora\n]"),
        ];
        for (before, after) in cases {
            let existing = format!("# top\nmembers: {before}\nlast: 1 # end\n");
            assert_eq!(patched(&existing, "members: [abe, ann, bob, zoe, zora]\nlast: 1\n").unwrap(), format!("# top\nmembers: {after}\nlast: 1 # end\n"));
        }
    }

    #[test]
    fn a_new_item_joins_a_list_in_a_flow_mapping() {
        let existing = "default: { # who\n  project: CLI, # main\n  members: [ann, zoe], # team\n}\n";
        assert_eq!(
            patched(existing, "default:\n  project: CLI\n  members: [ann, bob, zoe]\n").unwrap(),
            "default: { # who\n  project: CLI, # main\n  members: [ann, bob, zoe], # team\n}\n"
        );
    }

    #[test]
    fn a_new_flow_item_is_quoted_when_it_needs_to_be() {
        assert_eq!(patched("a: [x] # y\n", "a: [x, 'b, c']\n").unwrap(), "a: [x, \"b, c\"] # y\n");
    }

    #[test]
    fn an_item_leaves_a_flow_list_over_several_lines() {
        assert_eq!(patched("a: [\n  x,\n  y\n]\nb: 1 # c\n", "a: [y]\nb: 1\n").unwrap(), "a: [y]\nb: 1 # c\n");
    }

    #[test]
    fn a_comment_between_list_items_stays() {
        let existing = "# top\nissue:\n  types:\n  - Bug\n  # chore next\n  - Chore # keep\n  - Spike\n  # trailing\nagent: {}\n";
        let new = "issue:\n  types: [Bug, Chore, Feature]\nagent: {}\n";
        assert_eq!(
            patched(existing, new).unwrap(),
            "# top\nissue:\n  types:\n  - Bug\n  # chore next\n  - Chore # keep\n  - Feature\n  # trailing\nagent: {}\n"
        );
    }

    #[test]
    fn a_reordered_list_is_rewritten_under_its_key_line() {
        let existing = "# top\nissue:\n  types: # why\n  - Bug\n  # note\n  - Chore\n";
        let new = "issue:\n  types: [Chore, Bug]\n";
        assert_eq!(patched(existing, new).unwrap(), "# top\nissue:\n  types: # why\n  - Chore\n  - Bug\n");
    }

    #[test]
    fn a_column_zero_comment_inside_a_section_stays() {
        let existing = "agent:\n  worktree:\n# owner: 3\n    max_parallel_jobs: 3 # owner\n    waiting_run: [cargo]\n";
        let new = "agent:\n  worktree:\n    max_parallel_jobs: 4\n    waiting_run: [cargo]\n";
        assert_eq!(patched(existing, new).unwrap(), "agent:\n  worktree:\n# owner: 3\n    max_parallel_jobs: 4 # owner\n    waiting_run: [cargo]\n");
    }

    #[test]
    fn a_block_text_is_replaced_with_its_last_hash_line() {
        let existing = "a:\n  run: |\n    echo one\n    # in the text\n# next\nb: 1\n";
        assert_eq!(patched(existing, "a:\n  run: echo two\nb: 1\n").unwrap(), "a:\n  run: echo two\n# next\nb: 1\n");
    }

    #[test]
    fn split_comment_ignores_hashes_in_quotes() {
        assert_eq!(split_comment(" 'a # b' # c"), ("'a # b'".to_string(), Some("# c".to_string())));
        assert_eq!(split_comment(" a#b"), ("a#b".to_string(), None));
    }
}
