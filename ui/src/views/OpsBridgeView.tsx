import { useState } from 'react';
import type { LiveAuditEventDto, ServerHealthSnapshot } from '../lib/api';
import type { DailyBriefMeta } from '../types/domain';

interface OpsBridgeViewProps {
  meta: DailyBriefMeta;
  serverHealth: ServerHealthSnapshot | null;
  auditEvents: LiveAuditEventDto[];
  killSwitchActive: boolean;
  onClearKillSwitch: () => void;
  onConfirmNewsClear: () => void;
  onExportBrief: () => void;
}

export function OpsBridgeView({
  meta,
  serverHealth,
  auditEvents,
  killSwitchActive,
  onClearKillSwitch,
  onConfirmNewsClear,
  onExportBrief,
}: OpsBridgeViewProps) {
  const [exportedNote, setExportedNote] = useState<string | null>(null);

  function handleExport() {
    onExportBrief();
    setExportedNote(
      serverHealth
        ? `Triggered real snapshot export at ${new Date().toISOString().slice(11, 19)} UTC.`
        : `Brief preview triggered at ${new Date().toISOString().slice(11, 19)} UTC (offline preview).`,
    );
  }

  return (
    <div className="space-y-5">
      <div>
        <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
          Ops, Bridge &amp; AI Briefs
        </h1>
        <p className="mt-1 text-sm text-[var(--ink-secondary)]">
          MT5 TCP loopback bridge health, read-only Antigravity MCP snapshots, and fail-closed
          storage checks.
        </p>
      </div>

      <div className="grid gap-4 md:grid-cols-3">
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-medium text-[var(--ink-secondary)]">MT5 Bridge EA</div>
          <div
            className={`mt-1 text-lg font-semibold ${
              serverHealth?.bridgeStatus === 'connected'
                ? 'text-[var(--safe-fg)]'
                : 'text-[var(--caution-fg)]'
            }`}
          >
            {serverHealth
              ? serverHealth.bridgeStatus === 'connected'
                ? 'Online (Demo)'
                : 'Disconnected'
              : 'Offline preview'}
          </div>
          <div className="mt-1 font-num text-xs text-[var(--ink-secondary)]">
            127.0.0.1:19090 newline JSON
          </div>
        </div>

        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-medium text-[var(--ink-secondary)]">News calendar</div>
          <div
            className={`mt-1 text-lg font-semibold ${
              serverHealth?.newsStatus === 'fresh'
                ? 'text-[var(--safe-fg)]'
                : 'text-[var(--caution-fg)]'
            }`}
          >
            {serverHealth
              ? serverHealth.newsStatus === 'fresh'
                ? 'Fresh'
                : serverHealth.newsStatus === 'stale'
                  ? 'Stale (fail-closed)'
                  : 'Unavailable (fail-closed)'
              : 'Preview'}
          </div>
          <div className="mt-1 text-xs text-[var(--ink-secondary)]">
            Currency-aware ±10 min window
          </div>
          {serverHealth && serverHealth.newsStatus !== 'fresh' && (
            <button
              type="button"
              onClick={onConfirmNewsClear}
              className="mt-2 rounded border border-[var(--border-hair)] bg-[var(--bg-subtle)] px-2.5 py-1 text-xs font-medium text-[var(--ink-primary)] hover:bg-[var(--bg-canvas)]"
            >
              Confirm calendar clear (24h)
            </button>
          )}
        </div>

        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-medium text-[var(--ink-secondary)]">State store</div>
          <div className="mt-1 text-lg font-semibold text-[var(--safe-fg)]">
            {serverHealth ? serverHealth.dbMode : 'SQLite WAL (offline)'}
          </div>
          <div className="mt-1 text-xs text-[var(--ink-secondary)]">
            Atomic SOD equity, HWM &amp; kill switch
          </div>
        </div>
      </div>

      {killSwitchActive && (
        <section className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-[var(--halt-border)] bg-[var(--halt-bg)] p-4">
          <div>
            <div className="text-sm font-semibold text-[var(--halt-fg)]">
              Operator kill switch is ACTIVE
            </div>
            <div className="text-xs text-[var(--ink-secondary)]">
              New entries are halted across restarts. Existing broker Stop-Losses stay active.
            </div>
          </div>
          <button
            type="button"
            onClick={onClearKillSwitch}
            className="rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-3 py-1.5 text-sm font-semibold text-[var(--ink-primary)] hover:bg-[var(--bg-subtle)]"
          >
            Clear kill switch
          </button>
        </section>
      )}

      <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="text-base font-semibold text-[var(--ink-primary)]">
              Antigravity MCP &amp; Snapshot Briefs
            </h2>
            <p className="mt-0.5 text-sm text-[var(--ink-secondary)]">
              Read-only diagnostic files consumed by `pg-mcp` (zero live order tools exposed).
            </p>
          </div>
          <button
            type="button"
            onClick={handleExport}
            className="rounded-md bg-[var(--accent-brand)] px-4 py-2 text-sm font-semibold text-white hover:opacity-90"
          >
            Export Daily Brief
          </button>
        </div>

        {exportedNote && (
          <p
            role="status"
            className="mt-3 rounded-md border border-[var(--safe-border)] bg-[var(--safe-bg)] px-3 py-2 text-sm text-[var(--safe-fg)]"
          >
            {exportedNote}
          </p>
        )}

        <ul className="mt-4 divide-y divide-[#e5e9f0] text-sm">
          {meta.snapshotFiles.map((file) => (
            <li key={file} className="flex items-center justify-between py-2.5">
              <span className="font-num text-xs text-[var(--ink-primary)]">{file}</span>
              <span className="text-xs text-[var(--ink-secondary)]">Read-only snapshot</span>
            </li>
          ))}
        </ul>
      </section>

      {serverHealth && (
        <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
          <h2 className="text-base font-semibold text-[var(--ink-primary)]">Audit Log (SQLite)</h2>
          {auditEvents.length === 0 ? (
            <p className="mt-2 text-sm text-[var(--ink-secondary)]">No audit events logged yet.</p>
          ) : (
            <ul className="mt-3 divide-y divide-[#e5e9f0] text-sm">
              {auditEvents.map((ev) => (
                <li key={ev.id} className="flex flex-wrap items-center justify-between gap-2 py-2">
                  <div>
                    <span className="font-medium text-[var(--ink-primary)]">{ev.event_type}</span>{' '}
                    <span className="text-[var(--ink-secondary)]">{ev.detail}</span>
                  </div>
                  <span className="font-num text-xs text-[var(--ink-secondary)]">
                    {ev.created_at_utc.slice(0, 19)}Z
                  </span>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </div>
  );
}
