//! Project, project value and branding payloads.

use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Repository branding for the web UI (DEV-218).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BrandingResponse {
    /// Default theme id for everyone (`ui.theme`); absent = built-in default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Where `theme` comes from: `home` (the person's ~/.lotar, which wins)
    /// or `repository` (.tasks/config.yml). Absent with the built-in default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_source: Option<String>,
    /// The repository's own `ui.theme` when ~/.lotar overrides it, so the
    /// Config page can say so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_theme: Option<String>,
    /// The repository skin's path (`ui.theme_file`) when it is usable; the
    /// theme `custom` then shows it (CSS at /api/branding/theme.css).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_file: Option<String>,
    /// Name shown next to the logo and in the browser tab (`ui.name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The repository's folder name; the browser tab shows it without `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// The server is a hub: it serves other folders next to `repository`, so
    /// requests without a project act on `repository` only (DEV-1580).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hub: bool,
    /// URL of the logo, when one is configured and can be served.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// URL of the logo for dark mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_dark: Option<String>,
    /// URL of the app icon (browser tab icon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Without `ui.icon`: the repository's own icon file that `icon` shows
    /// (e.g. `public/favicon.svg`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_icon: Option<String>,
    /// Why configured images are not shown (missing file, not an image…).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// A commit's web page without the hash, from the first git remote on
    /// a known host; report comments link their commits with it (DEV-490).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandingUploadResponse {
    /// Path of the stored image, relative to the repository (for `ui.logo` etc.).
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrandingUploadRequest {
    /// `logo`, `logo-dark` or `icon`.
    pub image: String,
    pub filename: String,
    pub content_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectListResponse {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    #[serde(default)]
    pub projects: Vec<ProjectDTO>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDTO {
    pub name: String,
    pub prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectStatsDTO {
    pub name: String,
    pub open_count: u64,
    pub done_count: u64,
    pub recent_modified: Option<String>,
    pub tags_top: Vec<String>,
}

/// The distinct people, tags and custom field values a project's tasks hold,
/// for the task panel's suggestions without whole tasks (DEV-545).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TaskValuesDTO {
    /// Assignees and reporters as stored.
    pub people: Vec<String>,
    pub tags: Vec<String>,
    /// String and number values by field name; list fields item by item.
    pub custom_fields: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCreateRequest {
    /// Required: empty only so the route can answer "Project name is required".
    #[serde(default)]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub prefix: Option<String>,
    /// A non-string value is kept as its JSON text.
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "deserialize_text_values")]
    pub values: Option<BTreeMap<String, String>>,
}

fn deserialize_text_values<'de, D>(deserializer: D) -> Result<Option<BTreeMap<String, String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let values = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match values {
        Some(serde_json::Value::Object(map)) => Some(
            map.into_iter()
                .map(|(key, value)| match value {
                    serde_json::Value::String(text) => (key, text),
                    other => (key, other.to_string()),
                })
                .collect(),
        ),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // DEV-1183: the project routes serialize through these types; they must keep the JSON the
    // routes built by hand before.
    #[test]
    fn project_create_request_keeps_non_string_values_as_json_text() {
        let body: ProjectCreateRequest = serde_json::from_value(json!({"values": {"a": "x", "b": 3, "c": true}})).unwrap();
        assert!(body.name.is_empty());
        let values = body.values.unwrap();
        assert_eq!(values.get("a").map(String::as_str), Some("x"));
        assert_eq!(values.get("b").map(String::as_str), Some("3"));
        assert_eq!(values.get("c").map(String::as_str), Some("true"));
        let ignored: ProjectCreateRequest = serde_json::from_value(json!({"name": "P", "values": "nope"})).unwrap();
        assert!(ignored.values.is_none());
    }
}
