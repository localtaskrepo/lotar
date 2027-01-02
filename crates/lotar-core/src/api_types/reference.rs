//! Attachment, file and reference payloads of a task, and code snippets.

use serde::{Deserialize, Serialize};

use super::TaskDTO;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentUploadRequest {
    pub id: String,
    pub filename: String,
    pub content_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentUploadResponse {
    pub stored_path: String,
    pub attached: bool,
    pub task: TaskDTO,
    /// Camera, location and other personal metadata was removed from the
    /// image before it was stored (DEV-216).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub metadata_removed: bool,
    /// Problems worth telling the uploader about, e.g. an image extension on
    /// a file that is not an image. The upload still succeeded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// One file of an [`AttachmentUploadSetRequest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadSetFile {
    pub filename: String,
    /// Empty for an empty file.
    pub content_base64: String,
}

/// Files to attach together, all or none, with one write of the task (DEV-2588).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentUploadSetRequest {
    pub id: String,
    pub files: Vec<UploadSetFile>,
    /// Attachments (stored names) the upload takes the place of; only with
    /// one file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replace: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentUploadSetFile {
    pub stored_path: String,
    /// False when the task already had this attachment.
    pub attached: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub metadata_removed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentUploadSetResponse {
    /// The files in the order given.
    pub files: Vec<AttachmentUploadSetFile>,
    /// Whether the task changed.
    pub changed: bool,
    pub task: TaskDTO,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentReorderRequest {
    pub id: String,
    /// The task's attachments (stored names) in their new order. Must list
    /// every managed attachment of the task exactly once.
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentInfoRequest {
    #[serde(default)]
    pub project: Option<String>,
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub attachment: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentInfoResponse {
    pub items: Vec<AttachmentInfo>,
}

/// File names found in ticket text, to look up in the repository (DEV-549).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileResolveRequest {
    /// Directory of the repository file the references appear in, for
    /// relative links inside repository markdown.
    #[serde(default)]
    pub base: Option<String>,
    /// Project whose repository the names refer to; the server's own when
    /// unset. A hub serves several repositories (DEV-1019).
    #[serde(default)]
    pub project: Option<String>,
    pub references: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResolveItem {
    pub reference: String,
    /// Repository-relative path with `/` separators.
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResolveResponse {
    pub items: Vec<FileResolveItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentRemoveRequest {
    pub id: String,
    pub stored_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentRemoveResponse {
    pub task: TaskDTO,
    pub deleted: bool,
    pub still_referenced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkReferenceAddRequest {
    pub id: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkReferenceRemoveRequest {
    pub id: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeReferenceAddRequest {
    pub id: String,
    pub code: String,
    /// The checkout of the repository whose files are meant, as an absolute
    /// path; the one the instance works on without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeReferenceRemoveRequest {
    pub id: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReferenceAddRequest {
    pub id: String,
    /// Repository-relative file path (never a managed attachments-store
    /// blob; store content is referenced through attachment endpoints).
    pub path: String,
    /// The checkout of the repository whose files are meant, as an absolute
    /// path; the one the instance works on without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReferenceRemoveRequest {
    pub id: String,
    pub path: String,
    /// The checkout of the repository whose files are meant, as an absolute
    /// path; the one the instance works on without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenericReferenceAddRequest {
    pub id: String,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenericReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenericReferenceRemoveRequest {
    pub id: String,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenericReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceSnippetLineDTO {
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceSnippetDTO {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub highlight_start: usize,
    pub highlight_end: usize,
    pub lines: Vec<ReferenceSnippetLineDTO>,
    pub has_more_before: bool,
    pub has_more_after: bool,
    pub total_lines: usize,
}
