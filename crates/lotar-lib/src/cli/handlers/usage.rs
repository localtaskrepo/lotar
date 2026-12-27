//! `lotar usage`: each provider's newest usage-limit reading from agent
//! jobs (DEV-862), or with `--history` every change of one (DEV-1456), for
//! people and for scripts (`--format json`).

use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::provider_usage::{self, UsageReading};
use jiff::Timestamp;

pub struct UsageHandler;

impl UsageHandler {
    /// `history`: list the stored changes, filtered by provider and the
    /// time they start from, instead of each window's newest reading.
    /// `tasks_dir`: the folder whose `agent.providers` say how each
    /// provider's usage is read; without one, the global config's.
    pub fn execute(
        refresh: bool,
        history: Option<(Option<&str>, Option<&str>)>,
        tasks_dir: Option<&std::path::Path>,
        renderer: &OutputRenderer,
    ) -> LoTaRResult<()> {
        let registry = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(tasks_dir);
        let since = match history.and_then(|(_, since)| since) {
            Some(since) => Some(crate::services::agent_usage_history::time_bound(since, false)?),
            None => None,
        };
        if refresh && let Err(err) = provider_usage::refresh_agy_usage(&registry) {
            renderer.emit_warning(format!("Could not refresh Antigravity usage: {err}"));
        }
        let (file, readings) = match history {
            Some((provider, _)) => (provider_usage::history_path(), provider_usage::history(&registry, provider, since)?),
            None => (provider_usage::file_path(), provider_usage::readings(&registry)?),
        };
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "file": file, "readings": readings }));
            return Ok(());
        }
        if readings.is_empty() {
            match history {
                Some(_) => renderer.emit_info(format!("No stored usage readings match ({}).", file.display())),
                None => renderer.emit_info(format!("No usage readings yet: an agent job saves one when its agent reports a usage limit ({}).", file.display())),
            }
            return Ok(());
        }
        let mut rows: Vec<[String; 7]> = readings.iter().map(row).collect();
        // The history lists what was read at the time; the newest readings say how it is now.
        if history.is_none() {
            let now = Timestamp::now();
            for (row, _) in rows.iter_mut().zip(&readings).filter(|(_, reading)| has_reset(reading, now)) {
                row[3] = "-".to_string();
                row[4] = "not read".to_string();
            }
        }
        let header = ["PROVIDER", "ACCOUNT", "WINDOW", "USED", "STATUS", "RESETS AT", "READ AT"].map(str::to_string);
        let widths: Vec<usize> =
            (0..header.len()).map(|column| rows.iter().chain([&header]).map(|row| row[column].chars().count()).max().unwrap_or(0)).collect();
        for line in [&header].into_iter().chain(&rows) {
            let cells: Vec<String> = line.iter().zip(&widths).map(|(cell, width)| format!("{cell:<width$}")).collect();
            renderer.emit_raw_stdout(cells.join("  ").trim_end());
        }
        Ok(())
    }
}

/// Whether the reading's window has reset since: it says nothing about the
/// new one, as on the Agents page (`view/features/agents/providerUsage.ts`).
fn has_reset(reading: &UsageReading, now: Timestamp) -> bool {
    reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()).is_some_and(|resets| resets <= now)
}

fn row(reading: &UsageReading) -> [String; 7] {
    let or_dash = |value: Option<&str>| value.unwrap_or("-").to_string();
    [
        reading.provider.clone(),
        or_dash(reading.account.as_deref()),
        or_dash(reading.window.as_deref()),
        reading.used_percent.map_or_else(|| "-".to_string(), |used| format!("{used}%")),
        reading.status.clone(),
        or_dash(reading.resets_at.as_deref()),
        reading.read_at.clone(),
    ]
}
