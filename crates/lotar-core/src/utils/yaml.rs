//! Reading YAML files people save with any editor.

use serde::de::DeserializeOwned;
use serde_yaml_ng::Value;

/// `text` without the one byte order mark some Windows tools put in front of
/// UTF-8 text (DEV-2034). The YAML parser counts it as a column, so the first
/// key no longer lines up with the others.
pub fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Parse the YAML text of a file, with or without a byte order mark.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, serde_yaml_ng::Error> {
    serde_yaml_ng::from_str(without_bom(text))
}

/// The comments in `text`, each from its `#` to the end of the line. None for
/// text that doesn't parse.
pub fn comments(text: &str) -> impl Iterator<Item = &str> {
    let parsed = from_str::<Value>(text).ok();
    let mut from = 0;
    std::iter::from_fn(move || {
        let parsed = parsed.as_ref()?;
        while let Some(at) = text[from..].find('#').map(|found| from + found) {
            from = at + 1;
            // The parser drops comments without a word, so ask it: other text
            // after the `#` changes a value, but not a comment.
            let changed = format!("{}x{}", &text[..from], &text[from..]);
            if from_str::<Value>(&changed).is_ok_and(|value| value == *parsed) {
                let comment = text[at..].lines().next().unwrap_or_default();
                from = at + comment.len();
                return Some(comment.trim_end());
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::{comments, without_bom};

    #[test]
    fn comments_are_told_from_values() {
        let found = |text| comments(text).collect::<Vec<_>>();
        let text = "\u{feff}# top # still top\r\na: '# no' # after\nb: |+ # header\n  # no\n# below\nc: \"x\n  # no\"\nd: [e#f, # in list\n  '#0ea5e9']\n#";
        assert_eq!(found(text), ["# top # still top", "# after", "# header", "# below", "# in list", "#"]);
        assert_eq!(found("# only\n"), ["# only"]);
        for none in ["", "a: '#fff'\n", "a: b#c\n", "a: [ # broken\n"] {
            assert!(found(none).is_empty(), "{none:?}");
        }
    }

    #[test]
    fn only_one_leading_mark_goes() {
        assert_eq!(without_bom("a: 1\n"), "a: 1\n");
        assert_eq!(without_bom("\u{feff}a: 1\n"), "a: 1\n");
        assert_eq!(without_bom("\u{feff}\u{feff}a: \u{feff}1\n"), "\u{feff}a: \u{feff}1\n");
        assert_eq!(without_bom(""), "");
    }
}
