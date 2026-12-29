//! Structured JSON + Markdown daily brief exporter writing to `ops/snapshots/`.

use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use pg_core::Currency;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

/// Typed errors returned by `pg-mcp`.
#[derive(Debug, Error)]
pub enum McpError {
    /// Rejected tool invocation outside the read-only/research allowlist.
    #[error("forbidden MCP tool '{tool}': {reason}")]
    ForbiddenTool {
        /// Requested tool name.
        tool: String,
        /// Rejection reason.
        reason: String,
    },
    /// Filesystem write error while exporting `ops/snapshots/`.
    #[error("failed to write snapshot file '{path}': {reason}")]
    SnapshotIo {
        /// Target path.
        path: String,
        /// Error detail.
        reason: String,
    },
    /// JSON serialization error.
    #[error("failed to serialize brief JSON: {0}")]
    Serialize(String),
}

/// Concise daily brief consumed by Antigravity during `/protogen-ops-review`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyBrief {
    /// UTC timestamp when the snapshot was exported.
    pub generated_at_utc: DateTime<Utc>,
    /// Account identifier.
    pub account_id: String,
    /// Account display name.
    pub account_name: String,
    /// Firm reset timezone (`Etc/GMT-3`).
    pub reset_timezone: String,
    /// Start-of-day reference equity.
    pub sod_equity_usd: Decimal,
    /// Current floating equity.
    pub equity_usd: Decimal,
    /// High-water mark.
    pub high_water_mark_usd: Decimal,
    /// Active trailing/locked floor.
    pub trailing_floor_usd: Decimal,
    /// Whether trailing floor locked permanently at initial balance.
    pub trailing_locked: bool,
    /// Daily loss room remaining before breach.
    pub daily_loss_room_usd: Decimal,
    /// Overall DD room remaining before breach.
    pub overall_dd_room_usd: Decimal,
    /// Best single day share of total profit.
    pub best_day_share_pct: Decimal,
    /// Whether Daily Profit Lock is active today.
    pub daily_profit_locked: bool,
    /// Qualifying days completed / required.
    pub qualifying_days: u32,
    /// Required qualifying days per payout cycle.
    pub required_qualifying_days: u32,
    /// Current net signed currency exposure.
    pub net_exposure: BTreeMap<Currency, Decimal>,
    /// Upcoming high-impact news notes.
    pub upcoming_news: Vec<String>,
    /// Current anomaly alerts (if any).
    pub alerts: Vec<String>,
}

/// Renders a concise Markdown daily brief alongside `daily_brief.json`.
#[must_use]
pub fn render_daily_brief_markdown(brief: &DailyBrief) -> String {
    let mut md = String::new();
    md.push_str(&format!(
        "# ProtoGen Daily Brief — {}\n\n",
        brief.account_name
    ));
    md.push_str(&format!(
        "- **Generated (UTC):** `{}`\n- **Reset TZ:** `{}`\n",
        brief.generated_at_utc.to_rfc3339(),
        brief.reset_timezone
    ));
    md.push_str(&format!(
        "- **Equity / SOD / HWM:** `${}` / `${}` / `${}`\n",
        brief.equity_usd, brief.sod_equity_usd, brief.high_water_mark_usd
    ));
    md.push_str(&format!(
        "- **Trailing Floor:** `${}` ({})\n",
        brief.trailing_floor_usd,
        if brief.trailing_locked {
            "Locked"
        } else {
            "Trailing"
        }
    ));
    md.push_str(&format!(
        "- **DD Room:** Daily `${}` | Overall `${}`\n",
        brief.daily_loss_room_usd, brief.overall_dd_room_usd
    ));
    md.push_str(&format!(
        "- **Consistency & Days:** Best-day share `{}` | Profit Lock `{}` | Qualifying `{}/{}`\n\n",
        brief.best_day_share_pct,
        brief.daily_profit_locked,
        brief.qualifying_days,
        brief.required_qualifying_days
    ));
    md.push_str("## Upcoming News\n");
    if brief.upcoming_news.is_empty() {
        md.push_str("- None inside blackout lookahead.\n");
    } else {
        for item in &brief.upcoming_news {
            md.push_str(&format!("- {item}\n"));
        }
    }
    md.push_str("\n## Alerts\n");
    if brief.alerts.is_empty() {
        md.push_str("- None.\n");
    } else {
        for alert in &brief.alerts {
            md.push_str(&format!("- {alert}\n"));
        }
    }
    md
}

/// Atomically writes `daily_brief.json` and `daily_brief.md` into `snapshot_dir`.
pub fn write_daily_brief_files(snapshot_dir: &Path, brief: &DailyBrief) -> Result<(), McpError> {
    fs::create_dir_all(snapshot_dir).map_err(|err| McpError::SnapshotIo {
        path: snapshot_dir.display().to_string(),
        reason: err.to_string(),
    })?;

    let json_path = snapshot_dir.join("daily_brief.json");
    let json_text =
        serde_json::to_string_pretty(brief).map_err(|err| McpError::Serialize(err.to_string()))?;
    fs::write(&json_path, json_text).map_err(|err| McpError::SnapshotIo {
        path: json_path.display().to_string(),
        reason: err.to_string(),
    })?;

    let md_path = snapshot_dir.join("daily_brief.md");
    let md_text = render_daily_brief_markdown(brief);
    fs::write(&md_path, md_text).map_err(|err| McpError::SnapshotIo {
        path: md_path.display().to_string(),
        reason: err.to_string(),
    })?;

    Ok(())
}
