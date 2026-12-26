//! Jira's Atlassian Document Format (ADF) to and from Markdown-ish text
//! (DEV-262). Pulls used to glue words together and drop links, list
//! structure and line breaks; a later push then flattened the remote
//! description into one paragraph.
//!
//! Text form: blocks are separated by a blank line; a hard break is a
//! newline; `- ` bullet and `1. ` ordered list items; `#` headings; fenced
//! code blocks; `> ` quotes; `---` rules; links as `[text](url)` (or the bare
//! URL when text and URL are the same). Mentions, emoji, dates and status
//! lozenges become their text. Converting text to ADF and back returns the
//! same text, so unchanged descriptions are never pushed again.

use serde_json::{Map as JsonMap, Value as JsonValue, json};

pub(super) fn adf_to_text(value: &JsonValue) -> String {
    let Some(content) = value.get("content").and_then(|v| v.as_array()) else {
        return String::new();
    };
    blocks_to_text(content)
}

fn blocks_to_text(blocks: &[JsonValue]) -> String {
    blocks.iter().map(block_to_text).filter(|text| !text.trim().is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn node_type(node: &JsonValue) -> &str {
    node.get("type").and_then(|v| v.as_str()).unwrap_or("")
}

fn children(node: &JsonValue) -> &[JsonValue] {
    node.get("content").and_then(|v| v.as_array()).map(Vec::as_slice).unwrap_or(&[])
}

fn block_to_text(node: &JsonValue) -> String {
    match node_type(node) {
        "paragraph" => inline_to_text(children(node)).trim().to_string(),
        "heading" => {
            let level = node.pointer("/attrs/level").and_then(|v| v.as_u64()).unwrap_or(1).clamp(1, 6) as usize;
            format!("{} {}", "#".repeat(level), inline_to_text(children(node)).trim().replace('\n', " "))
        }
        "bulletList" | "orderedList" => list_to_text(node),
        "codeBlock" => {
            let language = node.pointer("/attrs/language").and_then(|v| v.as_str()).unwrap_or("");
            let code = inline_to_text(children(node));
            // Longer than any fence in the code itself.
            let inner = code.lines().map(|line| line.trim_start()).map(|line| line.len() - line.trim_start_matches('`').len()).max();
            let fence = "`".repeat(inner.map_or(3, |len| (len + 1).max(3)));
            format!("{fence}{language}\n{}\n{fence}", code.trim_end_matches('\n'))
        }
        "blockquote" => blocks_to_text(children(node))
            .lines()
            .map(|line| if line.is_empty() { ">".to_string() } else { format!("> {line}") })
            .collect::<Vec<_>>()
            .join("\n"),
        "rule" => "---".to_string(),
        "mediaSingle" | "mediaGroup" | "media" => String::new(),
        _ => {
            // Unknown blocks (panels, tables, ...): keep their text.
            if children(node).iter().any(is_inline) { inline_to_text(children(node)).trim().to_string() } else { blocks_to_text(children(node)) }
        }
    }
}

fn is_inline(node: &JsonValue) -> bool {
    matches!(node_type(node), "text" | "hardBreak" | "mention" | "emoji" | "date" | "inlineCard" | "status")
}

fn list_to_text(node: &JsonValue) -> String {
    let ordered = node_type(node) == "orderedList";
    let start = node.pointer("/attrs/order").and_then(|v| v.as_u64()).unwrap_or(1);
    let mut lines = Vec::new();
    for (index, item) in children(node).iter().enumerate() {
        let marker = if ordered { format!("{}. ", start + index as u64) } else { "- ".to_string() };
        // Markdown nests what is indented by the marker's width.
        let indent = " ".repeat(marker.len());
        for (index, line) in item_to_text(children(item)).split('\n').enumerate() {
            let prefix = if index == 0 { &marker } else { &indent };
            lines.push(if line.is_empty() { prefix.trim_end().to_string() } else { format!("{prefix}{line}") });
        }
    }
    lines.join("\n")
}

/// An item's blocks, with a blank line only where Markdown needs one.
fn item_to_text(blocks: &[JsonValue]) -> String {
    let mut out = String::new();
    let mut after_code = false;
    for block in blocks {
        let text = block_to_text(block);
        if text.trim().is_empty() {
            continue;
        }
        let is_list = matches!(node_type(block), "bulletList" | "orderedList");
        if out.is_empty() {
            // The marker stands alone above a list that comes first.
            out.push_str(if is_list { "\n" } else { "" });
        } else {
            let own_line = after_code || text.lines().next().is_some_and(|line| interrupts_paragraph(line, 1));
            out.push_str(if own_line { "\n" } else { "\n\n" });
        }
        out.push_str(&text);
        after_code = node_type(block) == "codeBlock";
    }
    out
}

fn inline_to_text(nodes: &[JsonValue]) -> String {
    let mut out = String::new();
    for node in nodes {
        let attr = |name: &str| node.pointer(&format!("/attrs/{name}")).and_then(|v| v.as_str()).map(str::to_string);
        match node_type(node) {
            "text" => {
                let text = node.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let href = node.get("marks").and_then(|v| v.as_array()).and_then(|marks| {
                    marks.iter().find(|mark| node_type(mark) == "link").and_then(|mark| mark.pointer("/attrs/href")).and_then(|v| v.as_str())
                });
                match href {
                    Some(href) if href == text => out.push_str(href),
                    Some(href) => out.push_str(&format!("[{text}]({href})")),
                    None => out.push_str(text),
                }
            }
            "hardBreak" => out.push('\n'),
            "mention" => out.push_str(&attr("text").unwrap_or_default()),
            "emoji" => out.push_str(&attr("text").or_else(|| attr("shortName")).unwrap_or_default()),
            "inlineCard" => out.push_str(&attr("url").unwrap_or_default()),
            "status" => out.push_str(&attr("text").unwrap_or_default()),
            "date" => {
                let rendered = attr("timestamp")
                    .and_then(|ms| ms.parse::<i64>().ok())
                    .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
                    .map(|date| date.strftime("%Y-%m-%d").to_string());
                out.push_str(&rendered.unwrap_or_default());
            }
            _ => {
                if let Some(text) = node.get("text").and_then(|v| v.as_str()) {
                    out.push_str(text);
                }
                out.push_str(&inline_to_text(children(node)));
            }
        }
    }
    out
}

pub(super) fn text_to_adf(text: &str) -> JsonValue {
    if text.trim().is_empty() {
        return JsonValue::Null;
    }
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    json!({"type": "doc", "version": 1, "content": parse_blocks(&lines, 0)})
}

/// Lists nested deeper than this stay text, so no input exhausts the stack.
const MAX_DEPTH: usize = 32;

/// Blocks of the document (`depth` 0), or of a list item or quote. Jira
/// allows only paragraphs, lists and code in those two, so other blocks stay
/// text there; their lines may be indented by any amount, as older pulls and
/// hand-written lists don't always match the marker's width.
fn parse_blocks(lines: &[String], depth: usize) -> Vec<JsonValue> {
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        if is_blank(line) {
            i += 1;
            continue;
        }
        if depth == 0 && indent_width(line) >= 4 {
            let len = lines[i..].iter().take_while(|line| is_blank(line) || indent_width(line) >= 4).count();
            let code: Vec<String> = lines[i..i + len].iter().map(|line| strip_indent(line, 4)).collect();
            blocks.push(code_block("", code.join("\n").trim_end()));
            i += len;
        } else if let Some(fence) = Fence::open(line) {
            let indent = indent_width(line);
            let body = &lines[i + 1..];
            let len = body.iter().position(|line| fence.closed_by(line) && indent_width(line) < indent + 4).unwrap_or(body.len());
            let code: Vec<String> = body[..len].iter().map(|line| strip_indent(line, indent)).collect();
            blocks.push(code_block(fence.language, &code.join("\n")));
            i += len + 2; // both fences
        } else if depth < MAX_DEPTH && list_marker(line).is_some() {
            let (list, used) = parse_list(&lines[i..], depth);
            blocks.push(list);
            i += used;
        } else if depth == 0
            && let Some((level, title)) = heading(line)
        {
            blocks.push(json!({"type": "heading", "attrs": {"level": level}, "content": parse_inline(title)}));
            i += 1;
        } else if depth == 0 && is_rule(line) {
            blocks.push(json!({"type": "rule"}));
            i += 1;
        } else if depth == 0 && quoted(line).is_some() {
            let inner: Vec<String> = lines[i..].iter().map_while(|line| quoted(line)).map(str::to_string).collect();
            i += inner.len();
            let mut content = parse_blocks(&inner, depth + 1);
            if content.is_empty() {
                content.push(paragraph(""));
            }
            blocks.push(json!({"type": "blockquote", "content": content}));
        } else {
            let start = i;
            i += 1;
            while i < lines.len() && !is_blank(&lines[i]) && !interrupts_paragraph(&lines[i], depth) {
                i += 1;
            }
            let text: Vec<&str> = lines[start..i].iter().map(|line| if depth == 0 { line.as_str() } else { line.trim() }).collect();
            blocks.push(paragraph(text.join("\n").trim()));
        }
    }
    blocks
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// Columns of leading whitespace; a tab reaches the next multiple of 4.
fn indent_width(line: &str) -> usize {
    line.chars().take_while(|ch| matches!(ch, ' ' | '\t')).fold(0, |width, ch| if ch == '\t' { width / 4 * 4 + 4 } else { width + 1 })
}

/// `line` without its first `columns` columns of indentation.
fn strip_indent(line: &str, columns: usize) -> String {
    let mut width = 0;
    let mut rest = line;
    while width < columns {
        if let Some(after) = rest.strip_prefix(' ') {
            width += 1;
            rest = after;
        } else if let Some(after) = rest.strip_prefix('\t') {
            width = width / 4 * 4 + 4;
            rest = after;
        } else {
            break;
        }
    }
    format!("{}{rest}", " ".repeat(width.saturating_sub(columns)))
}

struct Fence<'a> {
    mark: char,
    len: usize,
    language: &'a str,
}

impl<'a> Fence<'a> {
    fn open(line: &'a str) -> Option<Self> {
        let line = line.trim();
        let mark = line.chars().next().filter(|ch| matches!(ch, '`' | '~'))?;
        let language = line.trim_start_matches(mark);
        let len = line.len() - language.len();
        // "```code```" is inline code.
        (len >= 3 && !(mark == '`' && language.contains('`'))).then_some(Self { mark, len, language: language.trim() })
    }

    fn closed_by(&self, line: &str) -> bool {
        let line = line.trim();
        line.len() >= self.len && line.chars().all(|ch| ch == self.mark)
    }
}

fn code_block(language: &str, code: &str) -> JsonValue {
    let mut node = json!({"type": "codeBlock", "content": []});
    if !language.is_empty() {
        node["attrs"] = json!({"language": language});
    }
    // Jira refuses empty text nodes.
    if !code.is_empty() {
        node["content"] = json!([{"type": "text", "text": code}]);
    }
    node
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let line = line.trim_start();
    let title = line.trim_start_matches('#');
    let level = line.len() - title.len();
    ((1..=6).contains(&level) && title.starts_with(' ')).then(|| (level, title.trim()))
}

fn is_rule(line: &str) -> bool {
    line.trim() == "---"
}

fn quoted(line: &str) -> Option<&str> {
    if indent_width(line) >= 4 {
        return None;
    }
    let rest = line.trim_start().strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn paragraph(text: &str) -> JsonValue {
    json!({"type": "paragraph", "content": parse_inline(text)})
}

/// Whether `line` starts a new block right after a paragraph's line. As in
/// Markdown, an empty list item or a number other than 1 doesn't.
fn interrupts_paragraph(line: &str, depth: usize) -> bool {
    if depth == 0 && indent_width(line) >= 4 {
        return false;
    }
    Fence::open(line).is_some()
        || (depth < MAX_DEPTH && list_marker(line).is_some_and(|marker| !marker.text.is_empty() && marker.order.is_none_or(|order| order == 1)))
        || (depth == 0 && (heading(line).is_some() || quoted(line).is_some()))
}

struct ListMarker<'a> {
    indent: usize,
    /// The number of an ordered item.
    order: Option<u64>,
    /// Column at which the item's text starts.
    text_column: usize,
    text: &'a str,
}

fn list_marker(line: &str) -> Option<ListMarker<'_>> {
    let rest = line.trim_start();
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (order, width) = match digits {
        0 if rest.starts_with(['-', '*']) => (None, 1),
        1..=9 if rest[digits..].starts_with('.') => (Some(rest[..digits].parse().ok()?), digits + 1),
        _ => return None,
    };
    let after = &rest[width..];
    let text = after.trim();
    // A pull writes an empty item as a bare "-" or "2."; a bare "*" stays text.
    if !after.starts_with([' ', '\t']) && (!after.is_empty() || rest.starts_with('*')) {
        return None;
    }
    let indent = indent_width(line);
    // Up to 4 spaces after the marker belong to it.
    let gap = if text.is_empty() { 1 } else { Some(indent_width(after)).filter(|gap| *gap <= 4).unwrap_or(1) };
    Some(ListMarker { indent, order, text_column: indent + width + gap, text })
}

/// Parses the list that starts at `lines[0]`; returns its node and the lines
/// it took.
fn parse_list(lines: &[String], depth: usize) -> (JsonValue, usize) {
    let first_order = list_marker(&lines[0]).and_then(|marker| marker.order);
    let mut items: Vec<JsonValue> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if is_blank(&lines[i]) {
            i += 1;
            continue;
        }
        let Some(marker) = list_marker(&lines[i]).filter(|marker| marker.order.is_some() == first_order.is_some()) else {
            break;
        };
        let used = item_len(&lines[i..], &marker, depth);
        // Older pulls indented by 2 spaces under every marker.
        let indent = item_indent(&lines[i + 1..i + used], &marker);
        let mut inner = vec![marker.text.to_string()];
        inner.extend(lines[i + 1..i + used].iter().map(|line| strip_indent(line, indent)));
        let mut content = parse_blocks(&inner, depth + 1);
        if content.is_empty() {
            content.push(paragraph(""));
        }
        items.push(json!({"type": "listItem", "content": content}));
        i += used;
    }
    let mut node = JsonMap::new();
    node.insert("type".into(), json!(if first_order.is_some() { "orderedList" } else { "bulletList" }));
    if let Some(order) = first_order.filter(|order| *order != 1) {
        node.insert("attrs".into(), json!({"order": order}));
    }
    node.insert("content".into(), JsonValue::Array(items));
    (JsonValue::Object(node), i)
}

/// Columns the lines below an item's marker are indented by.
fn item_indent(lines: &[String], marker: &ListMarker) -> usize {
    lines
        .iter()
        .filter(|line| !is_blank(line))
        .map(|line| indent_width(line))
        .find(|indent| *indent > marker.indent)
        .map_or(marker.text_column, |indent| indent.min(marker.text_column))
}

/// The line's text behind all its markers, as in "- - text".
fn innermost_text(line: &str) -> &str {
    let mut text = line.trim();
    while let Some(marker) = list_marker(text) {
        text = marker.text;
    }
    text
}

/// Lines of the item that starts at `lines[0]`, without blank lines after it.
fn item_len(lines: &[String], marker: &ListMarker, depth: usize) -> usize {
    let first = innermost_text(marker.text);
    let mut fence = Fence::open(first);
    // Whether the line before is a paragraph's, which may go on unindented.
    let mut in_paragraph = fence.is_none() && !first.is_empty();
    let mut len = 1;
    for (index, line) in lines.iter().enumerate().skip(1) {
        if is_blank(line) {
            in_paragraph = false;
            continue;
        }
        let continues = in_paragraph
            && list_marker(line).is_none_or(|next| next.order.is_some() != marker.order.is_some())
            && !interrupts_paragraph(line, depth)
            && !(depth == 0 && is_rule(line));
        if indent_width(line) <= marker.indent && !continues {
            break;
        }
        len = index + 1;
        if let Some(open) = &fence {
            if open.closed_by(line) {
                fence = None;
            }
            in_paragraph = false;
        } else {
            let text = innermost_text(line);
            fence = Fence::open(text);
            in_paragraph = fence.is_none() && !text.is_empty();
        }
    }
    len
}

/// Inline text: newlines become hard breaks; `[text](url)` and bare
/// http(s) URLs become link-marked text.
fn parse_inline(text: &str) -> Vec<JsonValue> {
    let mut nodes = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            nodes.push(json!({"type": "hardBreak"}));
        }
        parse_links(line, &mut nodes);
    }
    nodes
}

fn push_text(nodes: &mut Vec<JsonValue>, text: &str, href: Option<&str>) {
    if text.is_empty() {
        return;
    }
    let mut node = json!({"type": "text", "text": text});
    if let Some(href) = href {
        node["marks"] = json!([{"type": "link", "attrs": {"href": href}}]);
    }
    nodes.push(node);
}

fn parse_links(line: &str, nodes: &mut Vec<JsonValue>) {
    let mut rest = line;
    let mut plain = String::new();
    while let Some(ch) = rest.chars().next() {
        // [text](url)
        if rest.starts_with('[')
            && let Some(close) = rest.find("](")
            && let Some(end) = link_end(&rest[close + 2..])
        {
            let label = &rest[1..close];
            let href = &rest[close + 2..close + 2 + end];
            if !label.contains('[') && is_url(href) {
                push_text(nodes, &std::mem::take(&mut plain), None);
                push_text(nodes, label, Some(href));
                rest = &rest[close + 2 + end + 1..];
                continue;
            }
        }
        if (rest.starts_with("http://") || rest.starts_with("https://")) && (plain.is_empty() || plain.ends_with(char::is_whitespace) || plain.ends_with('(')) {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let url = trim_url(&rest[..end]);
            if is_url(url) {
                push_text(nodes, &std::mem::take(&mut plain), None);
                push_text(nodes, url, Some(url));
                rest = &rest[url.len()..];
                continue;
            }
        }
        plain.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    push_text(nodes, &plain, None);
}

/// Where the `)` that closes a link is: parentheses in the URL come in pairs.
fn link_end(rest: &str) -> Option<usize> {
    let mut open = 0;
    for (index, ch) in rest.char_indices() {
        match ch {
            '(' => open += 1,
            ')' if open == 0 => return Some(index),
            ')' => open -= 1,
            _ if ch.is_whitespace() => break,
            _ => {}
        }
    }
    rest.find(')')
}

/// A bare URL without the punctuation after it, but with a `)` of its own.
fn trim_url(mut url: &str) -> &str {
    loop {
        let trimmed = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let trimmed = match trimmed.strip_suffix(')') {
            Some(rest) if trimmed.matches(')').count() > trimmed.matches('(').count() => rest,
            _ => trimmed,
        };
        if trimmed == url {
            return url;
        }
        url = trimmed;
    }
}

fn is_url(value: &str) -> bool {
    (value.starts_with("http://") || value.starts_with("https://")) && value.len() > 8 && !value.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(text: &str) {
        assert_eq!(adf_to_text(&text_to_adf(text)), text, "round trip of {text:?}");
    }

    #[test]
    fn structure_survives_a_pull() {
        let adf = json!({"type": "doc", "version": 1, "content": [
            {"type": "paragraph", "content": [
                {"type": "text", "text": "Line one"},
                {"type": "hardBreak"},
                {"type": "text", "text": "line two"},
            ]},
            {"type": "bulletList", "content": [
                {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "alpha"}]}]},
                {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "beta"}]}]},
            ]},
            {"type": "paragraph", "content": [
                {"type": "text", "text": "see "},
                {"type": "inlineCard", "attrs": {"url": "https://example.com/spec"}},
                {"type": "text", "text": " and "},
                {"type": "text", "text": "docs", "marks": [{"type": "link", "attrs": {"href": "https://example.com/docs"}}]},
                {"type": "text", "text": ", ask "},
                {"type": "mention", "attrs": {"id": "1", "text": "@Jane"}},
                {"type": "text", "text": " "},
                {"type": "emoji", "attrs": {"shortName": ":tada:", "text": "🎉"}},
            ]},
        ]});
        assert_eq!(
            adf_to_text(&adf),
            "Line one\nline two\n\n- alpha\n- beta\n\nsee https://example.com/spec and [docs](https://example.com/docs), ask @Jane 🎉"
        );
    }

    #[test]
    fn text_round_trips_through_adf() {
        round_trip("Hello world");
        round_trip("Line one\nline two\n\n- alpha\n- beta\n  - nested\n\n1. first\n2. second");
        round_trip("# Title\n\nsee [docs](https://example.com/docs) or https://example.com.");
        round_trip("```rust\nfn main() {}\n```\n\n> quoted\n> more\n\n---");
        assert_eq!(text_to_adf("   "), JsonValue::Null);
    }

    #[test]
    fn nested_lists_are_indented_by_the_marker_width() {
        // DEV-1851: Markdown ends the numbered list when its sub-items are
        // indented less than the marker's width.
        let paragraph = |text: &str| json!({"type": "paragraph", "content": [{"type": "text", "text": text}]});
        let bullets = |items: JsonValue| json!({"type": "bulletList", "content": items});
        let item = |content: JsonValue| json!({"type": "listItem", "content": content});
        let sub = |text: &str| bullets(json!([item(json!([paragraph(text)]))]));
        let deep = bullets(json!([item(json!([paragraph("sub b"), sub("deep")]))]));
        let adf = json!({"type": "doc", "version": 1, "content": [
            {"type": "orderedList", "attrs": {"order": 9}, "content": [
                item(json!([paragraph("nine"), sub("sub a")])),
                item(json!([paragraph("ten"), deep])),
                item(json!([paragraph("eleven")])),
            ]},
        ]});
        let text = "9. nine\n   - sub a\n10. ten\n    - sub b\n      - deep\n11. eleven";
        assert_eq!(adf_to_text(&adf), text);
        assert_eq!(text_to_adf(text), adf);
        // Text pulled before used 2 spaces per level.
        assert_eq!(text_to_adf("9. nine\n  - sub a\n10. ten\n  - sub b\n    - deep\n11. eleven"), adf);

        round_trip("- bullet\n  1. first\n     - sub\n  2. second");

        let with_break = json!({"content": [{"type": "orderedList", "content": [
            item(json!([{"type": "paragraph", "content": [{"type": "text", "text": "one"}, {"type": "hardBreak"}, {"type": "text", "text": "two"}]}])),
        ]}]});
        assert_eq!(adf_to_text(&with_break), "1. one\n   two");
    }

    #[test]
    fn pushed_text_keeps_lists_and_links() {
        let adf = text_to_adf("Intro\n\n- a\n- b\n\nsee https://x.example/y");
        let content = adf["content"].as_array().unwrap();
        assert_eq!(node_type(&content[0]), "paragraph");
        assert_eq!(node_type(&content[1]), "bulletList");
        assert_eq!(content[1]["content"].as_array().unwrap().len(), 2);
        let link = &content[2]["content"][1];
        assert_eq!(link["marks"][0]["attrs"]["href"], "https://x.example/y");
    }

    fn doc(content: &JsonValue) -> JsonValue {
        json!({"type": "doc", "version": 1, "content": content})
    }

    fn para(text: &str) -> JsonValue {
        json!({"type": "paragraph", "content": [{"type": "text", "text": text}]})
    }

    fn code(text: &str) -> JsonValue {
        json!({"type": "codeBlock", "content": [{"type": "text", "text": text}]})
    }

    fn list(kind: &str, items: &[JsonValue]) -> JsonValue {
        let items: Vec<JsonValue> = items.iter().map(|content| json!({"type": "listItem", "content": content})).collect();
        json!({"type": kind, "content": items})
    }

    fn heading(level: u64, text: &str) -> JsonValue {
        json!({"type": "heading", "attrs": {"level": level}, "content": [{"type": "text", "text": text}]})
    }

    #[test]
    fn code_blocks_in_list_items_round_trip() {
        // DEV-1880: each line became a paragraph, a blank line ended the list.
        let block = json!({"type": "codeBlock", "attrs": {"language": "rust"}, "content": [
            {"type": "text", "text": "fn main() {\n    a();\n\n\tb();\n- not an item\n```\n}"},
        ]});
        let adf = doc(&json!([list(
            "orderedList",
            &[
                json!([para("run"), block, para("after"), list("bulletList", &[json!([para("sub"), code("x\n\n  y")]), json!([code("only")])])]),
                json!([para("next")]),
            ]
        )]));
        let text = adf_to_text(&adf);
        assert_eq!(text_to_adf(&text), adf, "{text}");
        assert!(text.lines().all(|line| line.is_empty() || !line.trim().is_empty()), "no trailing spaces on blank lines: {text:?}");

        // Pulled before DEV-1851: 2 spaces under a numbered item.
        assert_eq!(
            text_to_adf("1. run\n  ```\n  a\n  \n    b\n  ```\n2. next"),
            doc(&json!([list("orderedList", &[json!([para("run"), code("a\n\n  b")]), json!([para("next")])])]))
        );
    }

    #[test]
    fn blocks_need_no_blank_line_between_them() {
        let ab = list("bulletList", &[json!([para("a")]), json!([para("b")])]);
        assert_eq!(text_to_adf("Steps:\n- a\n- b"), doc(&json!([para("Steps:"), ab])));
        assert_eq!(
            text_to_adf("# Title\ntext\n## Sub\n- a\n- b\n# End"),
            doc(&json!([heading(1, "Title"), para("text"), heading(2, "Sub"), ab, heading(1, "End")]))
        );
        assert_eq!(
            text_to_adf("text\n> quoted\n\n---\nmore"),
            doc(&json!([para("text"), {"type": "blockquote", "content": [para("quoted")]}, {"type": "rule"}, para("more")]))
        );
        // As in Markdown, a number other than 1 doesn't start a list in a text.
        round_trip("It was in\n1986. A good year");
        // The bullets used to swallow a numbered list right after them.
        assert_eq!(text_to_adf("- a\n- b\n1. one"), doc(&json!([ab, list("orderedList", &[json!([para("one")])])])));
    }

    #[test]
    fn list_items_keep_their_paragraphs() {
        let adf = doc(&json!([
            list("bulletList", &[json!([para("a"), para("more"), list("bulletList", &[json!([para("sub")])]), para("last")]), json!([para("b")])]),
            para("outside")
        ]));
        let text = "- a\n\n  more\n  - sub\n\n  last\n- b\n\noutside";
        assert_eq!(adf_to_text(&adf), text);
        assert_eq!(text_to_adf(text), adf);
        assert_eq!(text_to_adf("- a\n\n  more\n  - sub\n\n  last\n\n- b\n\noutside"), adf, "blank lines between items");
        assert_eq!(text_to_adf("- a\n\n\tmore"), doc(&json!([list("bulletList", &[json!([para("a"), para("more")])])])));
        // A line break in an item stays one.
        round_trip("1. one\n   two");
        assert_eq!(text_to_adf("- one\n  two")["content"][0]["content"][0]["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn empty_list_items_round_trip() {
        // DEV-1893: "2." became a line of the item above it.
        let empty = || json!([{"type": "paragraph", "content": []}]);
        for (kind, text) in [("orderedList", "1. a\n2.\n3. c\n4."), ("bulletList", "- a\n-\n- c\n-")] {
            let adf = doc(&json!([list(kind, &[json!([para("a")]), empty(), json!([para("c")]), empty()])]));
            assert_eq!(adf_to_text(&adf), text);
            assert_eq!(text_to_adf(text), adf);
        }
        let first = doc(&json!([list("orderedList", &[empty(), json!([para("a"), list("orderedList", &[empty(), json!([para("b")])])])])]));
        assert_eq!(text_to_adf(&adf_to_text(&first)), first);
        // As in Markdown, an empty item doesn't start a list in a text.
        round_trip("It was in\n1986.");
        round_trip("- in\n  1986.");
        round_trip("Version\n\n1.5");
    }

    #[test]
    fn list_items_and_quotes_hold_only_what_jira_allows() {
        // Its schema has no headings, quotes or rules in them.
        assert_eq!(text_to_adf("- # a\n- > b"), doc(&json!([list("bulletList", &[json!([para("# a")]), json!([para("> b")])])])));
        assert_eq!(text_to_adf("> # a"), doc(&json!([{"type": "blockquote", "content": [para("# a")]}])));
        assert_eq!(text_to_adf(">"), doc(&json!([{"type": "blockquote", "content": [{"type": "paragraph", "content": []}]}])));
        // Jira refuses empty text nodes.
        assert_eq!(text_to_adf("```\n\n```"), doc(&json!([{"type": "codeBlock", "content": []}])));
    }

    #[test]
    fn fences_and_indented_code_become_code_blocks() {
        assert_eq!(text_to_adf("~~~\n```\n~~~"), doc(&json!([code("```")])));
        assert_eq!(text_to_adf("````\n```\n````\nend"), doc(&json!([code("```"), para("end")])));
        assert_eq!(text_to_adf("text\n\n    # a\n\n      b\n\nend"), doc(&json!([para("text"), code("# a\n\n  b"), para("end")])));
        assert_eq!(text_to_adf("```\n    ```\n```"), doc(&json!([code("    ```")])));
        round_trip("```inline``` code");
        round_trip("````\n```\n````");
    }

    #[test]
    fn links_keep_parentheses_in_their_url() {
        let url = "https://en.wikipedia.org/wiki/Foo_(bar)";
        let link = |text: &str| json!({"type": "text", "text": text, "marks": [{"type": "link", "attrs": {"href": url}}]});
        let text = |text: &str| json!({"type": "text", "text": text});
        assert_eq!(parse_inline(&format!("[wiki]({url}) x")), vec![link("wiki"), text(" x")]);
        assert_eq!(parse_inline(&format!("([wiki]({url}))")), vec![text("("), link("wiki"), text(")")]);
        assert_eq!(parse_inline(&format!("({url}).")), vec![text("("), link(url), text(").")]);
    }

    #[test]
    fn a_second_pass_changes_nothing() {
        // A push compares texts after a pass through ADF, so any drift would
        // send an unchanged description again. All combinations of awkward lines.
        let lines = [
            "", "a", "- b", "-", "  - c", "    - d", "   e", "      f", "1. g", "2.", "3. h", "   3. i", "# j", "> k", "> - l", "```", "  ```", "~~~", "---",
            "\tm", "\t- n",
        ];
        let pass = |text: &str| adf_to_text(&text_to_adf(text));
        for n in 0..lines.len().pow(3) {
            let base = lines.len();
            let text = [n, n / base, n / base.pow(2)].map(|k| lines[k % base]).join("\n");
            let once = pass(&text);
            assert_eq!(pass(&once), once, "{text:?}");
            let letters = |text: &str| text.chars().filter(char::is_ascii_alphabetic).collect::<String>();
            assert_eq!(letters(&once), letters(&text), "text lost from {text:?}");
        }
    }
}
