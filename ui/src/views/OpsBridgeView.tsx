import { useState } from 'react';
import type { DailyBriefMeta } from '../types/domain';

interface OpsBridgeViewProps {
  meta: DailyBriefMeta;
  onExportBrief: () => void;
}

export function OpsBridgeView({ meta, onExportBrief }: OpsBridgeViewProps) {
  const [exportedNote, setExportedNote] = useState<string | null>(null);

  function handleExport() {
    onExportBrief();
    setExportedNote(`Brief exported at ${new Date().toISOString().slice(11, 19)} UTC (preview mode)`);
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
          <div className="mt-1 text-lg font-semibold text-[var(--caution-fg)]">
            {meta.bridgeStatus === 'sample_preview'
              ? 'Offline preview'
              : meta.bridgeStatus === 'online_demo'
                ? 'Online (Demo)'
                : 'Disconnected'}
          </div>
          <div className="mt-1 font-num text-xs text-[var(--ink-secondary)]">
            127.0.0.1:19090 newline JSON
          </div>
        </div>

        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-medium text-[var(--ink-secondary)]">News calendar</div>
          <div className="mt-1 text-lg font-semibold text-[var(--safe-fg)]">
            {meta.newsCalendarStatus === 'fresh' ? 'Fresh' : 'Stale (fail-closed)'}
          </div>
          <div className="mt-1 text-xs text-[var(--ink-secondary)]">
            Currency-aware ±10 min window
          </div>
        </div>

        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-medium text-[var(--ink-secondary)]">State store</div>
          <div className="mt-1 text-lg font-semibold text-[var(--safe-fg)]">SQLite WAL ready</div>
          <div className="mt-1 text-xs text-[var(--ink-secondary)]">
            Atomic SOD equity &amp; HWM writes
          </div>
        </div>
      </div>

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
    </div>
  );
}
