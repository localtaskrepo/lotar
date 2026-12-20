//! Durations and names as lotar-agent writes them in logs, notes and file names.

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

#[cfg(test)]
mod tests {
    use super::*;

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
