//! `lotar verify` (DEV-138): the read-only repository gate for hooks and CI.
//! Exit 0 passes, 1 has blocking findings, 2 could not verify.

use crate::output::{OutputFormat, OutputRenderer};
use crate::services::verify_service::{self, VerifyMode, VerifyReport, VerifySeverity};
use crate::workspace::TasksDirectoryResolver;

/// The process exit code for a run that could not verify.
pub const EXIT_FAILED: i32 = 2;
/// The process exit code for blocking findings.
pub const EXIT_BLOCKED: i32 = 1;

#[derive(clap::Args, Debug, Clone, Copy)]
pub struct VerifyArgs {
    /// Check what is staged for the next commit (the Git index) instead of the working tree
    #[arg(long)]
    pub staged: bool,
    /// Warnings block too
    #[arg(long)]
    pub strict: bool,
}

pub struct VerifyHandler;

impl VerifyHandler {
    /// The exit code: 0 passed, [`EXIT_BLOCKED`] or [`EXIT_FAILED`].
    pub fn execute(args: VerifyArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> i32 {
        let mode = if args.staged { VerifyMode::Staged } else { VerifyMode::WorkingTree };
        match verify_service::verify(&resolver.path, mode, args.strict) {
            Ok(report) => {
                render(renderer, &report);
                if report.passed { 0 } else { EXIT_BLOCKED }
            }
            Err(error) => fail(&error, renderer),
        }
    }
}

/// Say why the run could not verify; answers [`EXIT_FAILED`].
pub fn fail(error: &str, renderer: &OutputRenderer) -> i32 {
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(&serde_json::json!({ "status": "error", "message": error }));
    } else {
        renderer.emit_error(format_args!("Could not verify: {error}"));
    }
    EXIT_FAILED
}

fn render(renderer: &OutputRenderer, report: &VerifyReport) {
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(report);
        return;
    }
    for finding in &report.findings {
        let label = match (finding.blocking, finding.severity) {
            (true, _) => "blocking",
            (false, VerifySeverity::Error) => "error (pre-existing)",
            (false, VerifySeverity::Warning) => "warning",
        };
        let check = serde_json::to_value(finding.check).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        let location = if finding.location.is_empty() { String::new() } else { format!(" {}", finding.location) };
        renderer.emit_raw_stdout(format_args!("{label} [{check}/{}]{location}: {}", finding.code, finding.message));
    }
    let what = if report.mode == VerifyMode::Staged { "staged changes" } else { "working tree" };
    let summary = format!("{what}: {} error(s), {} warning(s), {} blocking", report.errors, report.warnings, report.blocking);
    if report.passed {
        renderer.emit_success(format_args!("Verify passed, {summary}"));
    } else {
        renderer.emit_error(format_args!("Verify failed, {summary}"));
    }
}
