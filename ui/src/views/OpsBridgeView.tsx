import { useState } from 'react';
import { ShieldCheck } from 'lucide-react';
import { BrokerBadge } from '../components/StatusBadge';
import type { LiveAuditEventDto, ServerHealthSnapshot } from '../lib/api';
import type { AccountSummary, DailyBriefMeta } from '../types/domain';

interface OpsBridgeViewProps {
  account: AccountSummary;
  meta: DailyBriefMeta;
  serverHealth: ServerHealthSnapshot | null;
  auditEvents: LiveAuditEventDto[];
  killSwitchActive: boolean;
  onClearKillSwitch: () => void;
  onConfirmNewsClear: () => void;
  onExportBrief: () => void;
}

export function OpsBridgeView({
  account,
  meta,
  serverHealth,
  auditEvents,
  killSwitchActive,
  onClearKillSwitch,
  onConfirmNewsClear,
  onExportBrief,
}: OpsBridgeViewProps) {
  const [exportedNote, setExportedNote] = useState<string | null>(null);
  const bridgeConnected = serverHealth?.bridgeStatus === 'connected';
  const isPreview = serverHealth === null;
  const newsAllowed = account.newsBlackoutEnabled === false;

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
          Multi-broker loopback bridge status (NinjaTrader 8 SIM, Sim Replay, MT5 Demo), read-only
          Antigravity MCP snapshots, and fail-closed SQLite WAL persistence.
        </p>
      </div>

      <div className="grid gap-4 md:grid-cols-3">
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-[var(--ink-secondary)]">Active Bridge</span>
            <BrokerBadge
              brokerKind={account.brokerKind}
              bridgeConnected={bridgeConnected}
              isPreview={isPreview}
            />
          </div>
          <div
            className={`mt-2 text-lg font-semibold ${
              bridgeConnected
                ? 'text-[var(--safe-fg)]'
                : isPreview
                  ? 'text-[var(--caution-fg)]'
                  : 'text-[var(--halt-fg)]'
            }`}
          >
            {isPreview
              ? account.brokerKind === 'nt8'
                ? 'NT8 SIM (Preview)'
                : account.brokerKind === 'sim'
                  ? 'SIM REPLAY (Preview)'
                  : 'MT5 DEMO (Preview)'
              : bridgeConnected
                ? account.brokerKind === 'nt8'
                  ? 'NT8 SIM Online'
                  : account.brokerKind === 'sim'
                    ? 'SIM REPLAY Active'
                    : 'MT5 DEMO Online'
                : 'DISCONNECTED'}
          </div>
          <div className="mt-1 font-num text-xs text-[var(--ink-secondary)]">
            {account.brokerKind === 'nt8'
              ? '127.0.0.1 NT8 newline-JSON · require_sim=true'
              : account.brokerKind === 'sim'
                ? 'In-process deterministic ExecutionPort replay'
                : '127.0.0.1:19090 MT5 newline-JSON (zero DLLs)'}
          </div>
        </div>

        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-medium text-[var(--ink-secondary)]">News calendar</div>
          <div
            className={`mt-2 text-lg font-semibold ${
              newsAllowed || serverHealth?.newsStatus === 'fresh'
                ? 'text-[var(--safe-fg)]'
                : 'text-[var(--caution-fg)]'
            }`}
          >
            {newsAllowed
              ? 'Allowed (Lucid policy)'
              : serverHealth
                ? serverHealth.newsStatus === 'fresh'
                  ? 'Fresh'
                  : serverHealth.newsStatus === 'stale'
                    ? 'Stale (fail-closed)'
                    : 'Unavailable (fail-closed)'
                : 'Preview'}
          </div>
          <div className="mt-1 text-xs text-[var(--ink-secondary)]">
            {newsAllowed
              ? 'News trading enabled on LucidFlex / LucidPro — no entry block.'
              : 'FundingPips FX: currency-aware ±10 min blackout window.'}
          </div>
          {!newsAllowed && serverHealth && serverHealth.newsStatus !== 'fresh' && (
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
          <div className="mt-2 text-lg font-semibold text-[var(--safe-fg)]">
            {serverHealth ? serverHealth.dbMode : 'SQLite WAL (offline)'}
          </div>
          <div className="mt-1 text-xs text-[var(--ink-secondary)]">
            Atomic EOD HWM, MLL lock, soft DLL &amp; shared open positions
          </div>
        </div>
      </div>

      {/* Bridge Lanes Summary */}
      <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
        <h2 className="text-sm font-semibold text-[var(--ink-primary)]">
          Supported Execution Adapters (<code className="text-xs">ExecutionPort</code>)
        </h2>
        <div className="mt-3 grid gap-2.5 text-xs md:grid-cols-3">
          <div className="flex items-center justify-between rounded-md border border-[var(--border-hair)] bg-[#fafbfc] p-3">
            <div>
              <div className="font-semibold text-[var(--ink-primary)]">NinjaTrader 8 Bridge</div>
              <div className="text-[var(--ink-secondary)]">Zero-DLL C# AddOn · OCO SL required</div>
            </div>
            <BrokerBadge
              brokerKind="nt8"
              bridgeConnected={bridgeConnected && account.brokerKind === 'nt8'}
              isPreview={isPreview}
            />
          </div>
          <div className="flex items-center justify-between rounded-md border border-[var(--border-hair)] bg-[#fafbfc] p-3">
            <div>
              <div className="font-semibold text-[var(--ink-primary)]">Sim Replay Port</div>
              <div className="text-[var(--ink-secondary)]">Tick/bar replay · 16:40 ET auto-flat</div>
            </div>
            <BrokerBadge brokerKind="sim" bridgeConnected isPreview />
          </div>
          <div className="flex items-center justify-between rounded-md border border-[var(--border-hair)] bg-[#fafbfc] p-3">
            <div>
              <div className="font-semibold text-[var(--ink-primary)]">MT5 Bridge EA</div>
              <div className="text-[var(--ink-secondary)]">127.0.0.1:19090 · FundingPips FX</div>
            </div>
            <BrokerBadge
              brokerKind="mt5"
              bridgeConnected={bridgeConnected && account.brokerKind === 'mt5'}
              isPreview={isPreview}
            />
          </div>
        </div>
      </section>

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
            <p className="mt-0.5 flex items-center gap-1.5 text-sm text-[var(--ink-secondary)]">
              <ShieldCheck className="h-4 w-4 text-[var(--safe-fg)]" aria-hidden="true" />
              <span>
                Strictly read-only: <code className="font-num text-xs">pg-mcp</code> exposes zero
                order-execution, modification, closing, or limit-editing tools.
              </span>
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

        {meta.snapshotFiles.length === 0 ? (
          <p className="mt-4 text-sm text-[var(--ink-secondary)]">
            No snapshots exported in this session yet. Click Export Daily Brief above to generate
            fresh read-only snapshot files.
          </p>
        ) : (
          <ul className="mt-4 divide-y divide-[#e5e9f0] text-sm">
            {meta.snapshotFiles.map((file) => (
              <li key={file} className="flex items-center justify-between py-2.5">
                <span className="font-num text-xs text-[var(--ink-primary)]">{file}</span>
                <span className="text-xs text-[var(--ink-secondary)]">Read-only snapshot</span>
              </li>
            ))}
          </ul>
        )}
      </section>

      {serverHealth && (
        <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
          <h2 className="text-base font-semibold text-[var(--ink-primary)]">Audit Log (SQLite)</h2>
          {auditEvents.length === 0 ? (
            <p className="mt-2 text-sm text-[var(--ink-secondary)]">No audit events logged yet.</p>
          ) : (
            <ul className="mt-3 divide-y divide-[#e5e9f0] text-sm">
              {auditEvents.map((ev) => {
                const isFailure =
                  ev.event_type.endsWith('_failed') ||
                  ev.event_type === 'order_rejected' ||
                  ev.event_type === 'bridge_disconnected';
                return (
                  <li
                    key={ev.id}
                    className={`flex flex-wrap items-center justify-between gap-2 py-2 ${
                      isFailure ? 'rounded bg-[#fef2f2] px-2 -mx-2' : ''
                    }`}
                  >
                    <div>
                      <span
                        className={`font-medium ${
                          isFailure ? 'text-[#b91c1c]' : 'text-[var(--ink-primary)]'
                        }`}
                      >
                        {ev.event_type}
                      </span>{' '}
                      <span className="text-[var(--ink-secondary)]">{ev.detail}</span>
                    </div>
                    <span className="font-num text-xs text-[var(--ink-secondary)]">
                      {ev.created_at_utc.slice(0, 19)}Z
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      )}
    </div>
  );
}
