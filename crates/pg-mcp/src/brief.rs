//! Structured JSON + Markdown daily brief exporter writing to `ops/snapshots/`.

use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use pg_core::Currency;
use pg_risk::CorrelationExposureMatrix;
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
    /// Highest closed end-of-day balance observed (USD).
    #[serde(default)]
    pub eod_balance_hwm_usd: Decimal,
    /// Fixed locked MLL floor in USD once permanently locked (`None` if unlocked).
    #[serde(default)]
    pub mll_locked_at_usd: Option<Decimal>,
    /// Effective daily loss limit in USD (handles fixed caps and LucidScale DLL).
    #[serde(default)]
    pub active_daily_loss_limit_usd: Decimal,
    /// Whether the soft daily loss limit pause is active for the current session.
    #[serde(default)]
    pub soft_dll_tripped: bool,
    /// Whether `generated_at_utc` falls inside the session entry-halt or closed window.
    #[serde(default)]
    pub in_entry_halt_window: bool,
    /// Whether `generated_at_utc` falls inside the session force-flat window.
    #[serde(default)]
    pub in_force_flat_window: bool,
    /// Seconds remaining until the mandatory flat cutoff (`None` when not configured).
    #[serde(default)]
    pub seconds_until_flat_cutoff: Option<i64>,
    /// Whether a consistency cap is active on this profile.
    #[serde(default)]
    pub consistency_enabled: bool,
    /// Account-lifetime best single day share of total positive profit.
    #[serde(default)]
    pub lifetime_best_day_share_pct: Decimal,
    /// Whether the required payout balance buffer has been met.
    #[serde(default)]
    pub payout_buffer_met: bool,
    /// Withdrawable payout amount in USD after buffer, share, and cap rules.
    #[serde(default)]
    pub withdrawable_payout_usd: Decimal,
    /// Number of payout requests already recorded on this account.
    #[serde(default)]
    pub payout_count: u32,
    /// Whether an evaluation account has reached its profit target.
    #[serde(default)]
    pub eval_passed: bool,
    /// Account-lifetime net profit share from trades held `<= max_hold_seconds`.
    #[serde(default)]
    pub microscalp_profit_share_pct: Decimal,
    /// Whether the sticky anti-microscalping entry halt is currently latched.
    #[serde(default)]
    pub microscalp_halt_latched: bool,
    /// Remaining calendar days before inactivity deletion (`None` when disabled).
    #[serde(default)]
    pub days_until_inactivity_deletion: Option<i64>,
    /// Active scaling-tier contract cap in micro-equivalents (`None` when uncapped).
    #[serde(default)]
    pub scaling_cap_micros: Option<u32>,
    /// Current net signed currency exposure.
    pub net_exposure: BTreeMap<Currency, Decimal>,
    /// Current correlation-group exposure matrix across open/pending positions.
    #[serde(default)]
    pub correlation_exposure: CorrelationExposureMatrix,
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
    let mll_lock_label = match brief.mll_locked_at_usd {
        Some(lock) => format!("Locked at `${lock}`"),
        None if brief.trailing_locked => "Locked".to_owned(),
        None => "Trailing".to_owned(),
    };
    md.push_str(&format!(
        "- **EOD HWM / Trailing Floor:** `${}` / `${}` ({mll_lock_label})\n",
        brief.eod_balance_hwm_usd, brief.trailing_floor_usd
    ));
    md.push_str(&format!(
        "- **DD Room:** Daily `${}` (limit `${}`, soft DLL tripped `{}`) | Overall `${}`\n",
        brief.daily_loss_room_usd,
        brief.active_daily_loss_limit_usd,
        brief.soft_dll_tripped,
        brief.overall_dd_room_usd
    ));
    let cutoff_label = brief
        .seconds_until_flat_cutoff
        .map_or_else(|| "n/a".to_owned(), |secs| format!("{secs}s"));
    md.push_str(&format!(
        "- **Session Flat Window:** Entry halt `{}` | Force flat `{}` | Cutoff countdown `{cutoff_label}`\n",
        brief.in_entry_halt_window, brief.in_force_flat_window
    ));
    md.push_str(&format!(
        "- **Consistency & Days:** Enabled `{}` | Best-day share `{}` (lifetime `{}`) | Profit Lock `{}` | Qualifying `{}/{}`\n",
        brief.consistency_enabled,
        brief.best_day_share_pct,
        brief.lifetime_best_day_share_pct,
        brief.daily_profit_locked,
        brief.qualifying_days,
        brief.required_qualifying_days
    ));
    md.push_str(&format!(
        "- **Payout & Status:** Buffer met `{}` | Withdrawable `${}` | Payout count `{}` | Eval passed `{}`\n",
        brief.payout_buffer_met,
        brief.withdrawable_payout_usd,
        brief.payout_count,
        brief.eval_passed
    ));
    let scaling_label = brief
        .scaling_cap_micros
        .map_or_else(|| "uncapped".to_owned(), |cap| format!("{cap} micros"));
    let inactivity_label = brief
        .days_until_inactivity_deletion
        .map_or_else(|| "disabled".to_owned(), |d| format!("{d}d"));
    md.push_str(&format!(
        "- **Guards:** Scaling cap `{scaling_label}` | Microscalp share `{}` (latched `{}`) | Inactivity `{inactivity_label}`\n\n",
        brief.microscalp_profit_share_pct, brief.microscalp_halt_latched
    ));
    md.push_str("## Correlation Exposure\n");
    let active_groups: Vec<_> = brief
        .correlation_exposure
        .by_group
        .iter()
        .filter(|(_, entry)| entry.position_count > 0)
        .collect();
    if active_groups.is_empty() {
        md.push_str("- Flat across all correlation groups.\n\n");
    } else {
        for (group, entry) in active_groups {
            md.push_str(&format!(
                "- **{group}:** positions `{}` | total `{}` (long `{}` / short `{}`) | `{}` micro-eq\n",
                entry.position_count,
                entry.total_risk_pct,
                entry.long_risk_pct,
                entry.short_risk_pct,
                entry.micro_equivalents
            ));
        }
        md.push('\n');
    }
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
