//! Durations and names as lotar-agent writes them in logs, notes and file names,
//! and command output as it quotes it.

use regex::Regex;
use std::sync::LazyLock;
use std::time::Duration;

/// A duration for a log line or note: `850 ms`, `12 s`, `3 min` (rounded
/// up), `2 h 5 min` from two hours on.
pub fn duration_text(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs == 0 {
        return format!("{} ms", duration.as_millis());
    }
    if secs < 60 {
        return format!("{secs} s");
    }
    let minutes = secs.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0 | 1, _) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, rest) => format!("{hours} h {rest} min"),
    }
}

/// `raw` with every character other than ASCII letters, digits and those in
/// `keep` replaced by `replacement`, for a file or session name.
pub fn safe_name(raw: &str, keep: &str, replacement: char) -> String {
    raw.chars().map(|c| if c.is_ascii_alphanumeric() || keep.contains(c) { c } else { replacement }).collect()
}

/// Terminal control sequences: `ESC [ ... m` and its kind, `ESC ] ...` (a
/// link or title), `ESC ( B`, and a colour code as `gh` prints it, `^[[33m`.
static TERMINAL_CODES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[ -/]+[0-~]|\^\[\[[0-9;]*m").expect("terminal codes pattern"));

/// What is left of a colour code when the text before it was cut off.
static CUT_COLOUR_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\[[0-9;]*|[0-9;]+)m").expect("cut colour code pattern"));

/// `output` without its terminal colour codes, to quote it in a comment
/// (DEV-2220). `cut`: its start was dropped, maybe within a code.
pub fn without_colour_codes(output: &str, cut: bool) -> String {
    let output = if cut { CUT_COLOUR_CODE.replace(output, "") } else { output.into() };
    TERMINAL_CODES.replace_all(&output, "").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_codes_go_and_other_text_stays() {
        for (output, plain) in [
            ("\x1b[33mtabindex\x1b[39m=\x1b[32m\"-1\"\x1b[39m", "tabindex=\"-1\""),
            ("^[[38;5;1m✖^[[0m [1/1] arr[0m]", "✖ [1/1] arr[0m]"),
            ("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x07 \x1b(B\x1b[mend\x1b[2K", "link end"),
            ("[33m kept, `^[[a-z]` too\n", "[33m kept, `^[[a-z]` too\n"),
        ] {
            assert_eq!(without_colour_codes(output, false), plain);
        }
        assert_eq!(without_colour_codes("[33mcut\x1b[39m", true), "cut");
        assert_eq!(without_colour_codes("3;1mcut", true), "cut");
        assert_eq!(without_colour_codes("[1/1] cut", true), "[1/1] cut");
    }

    #[test]
    fn durations_read_in_the_largest_useful_unit() {
        assert_eq!(duration_text(Duration::from_millis(850)), "850 ms");
        assert_eq!(duration_text(Duration::from_secs(40)), "40 s");
        assert_eq!(duration_text(Duration::from_secs(61)), "2 min");
        assert_eq!(duration_text(Duration::from_secs(90 * 60)), "90 min");
        assert_eq!(duration_text(Duration::from_secs(120 * 60)), "2 h");
        assert_eq!(duration_text(Duration::from_secs(125 * 60)), "2 h 5 min");
    }

    #[test]
    fn names_keep_letters_digits_and_the_given_characters() {
        assert_eq!(safe_name("claude/opus 5", "-_", '_'), "claude_opus_5");
        assert_eq!(safe_name("my repo.v2", "._-", '-'), "my-repo.v2");
    }
}
