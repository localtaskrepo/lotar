//! Reading YAML files people save with any editor.

use serde::de::DeserializeOwned;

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

#[cfg(test)]
mod tests {
    use super::without_bom;

    #[test]
    fn only_one_leading_mark_goes() {
        assert_eq!(without_bom("a: 1\n"), "a: 1\n");
        assert_eq!(without_bom("\u{feff}a: 1\n"), "a: 1\n");
        assert_eq!(without_bom("\u{feff}\u{feff}a: \u{feff}1\n"), "\u{feff}a: \u{feff}1\n");
        assert_eq!(without_bom(""), "");
    }
}
