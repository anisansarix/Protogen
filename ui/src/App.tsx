import { useCallback, useEffect, useRef, useState } from 'react';
import {
  Activity,
  BarChart3,
  Briefcase,
  FlaskConical,
  LayoutDashboard,
  ShieldAlert,
  Terminal,
} from 'lucide-react';
import { ConfirmDialog } from './components/ConfirmDialog';
import { BrokerBadge, PhaseBadge } from './components/StatusBadge';
import {
  SAMPLE_ACCOUNTS,
  SAMPLE_ATTRIBUTION,
  SAMPLE_NEWS,
  SAMPLE_OPS_META,
  SAMPLE_STRATEGIES,
  SAMPLE_TICKETS,
} from './data/sampleState';
import {
  fetchAuditLog,
  fetchLiveCompliance,
  fetchQuantRuns,
  fetchServerHealth,
  postExportBrief,
  postKillSwitch,
  postQuantRun,
  putNewsConfirmedEmpty,
  type LiveAuditEventDto,
  type LiveBacktestRunDto,
  type LiveQuantRunPayload,
  type ServerHealthSnapshot,
} from './lib/api';
import { connectServerEvents } from './lib/ws';
import { accountPhaseLabel, formatUsd } from './lib/format';
import type { ComplianceStatus, SignalTicketItem, ViewId } from './types/domain';
import { AccountsPayoutView } from './views/AccountsPayoutView';
import { AttributionView } from './views/AttributionView';
import { CommandCenterView } from './views/CommandCenterView';
import { OpsBridgeView } from './views/OpsBridgeView';
import { QuantLabView } from './views/QuantLabView';
import { SignalDeskView } from './views/SignalDeskView';

interface NavItem {
  id: ViewId;
  label: string;
  pageTitle: string;
  icon: typeof LayoutDashboard;
}

const NAV_ITEMS: NavItem[] = [
  { id: 'command', label: 'Command', pageTitle: 'Command Center', icon: LayoutDashboard },
  { id: 'signals', label: 'Signal Desk', pageTitle: 'Signal & Execution Desk', icon: Activity },
  { id: 'accounts', label: 'Payout Plan', pageTitle: 'Accounts & Payout Planner', icon: Briefcase },
  { id: 'attribution', label: 'Attribution', pageTitle: 'Portfolio & Attribution', icon: BarChart3 },
  { id: 'quant', label: 'Quant Lab', pageTitle: 'Quant Lab', icon: FlaskConical },
  { id: 'ops', label: 'Ops & Brief', pageTitle: 'Ops, Bridge & AI Briefs', icon: Terminal },
];

const VALID_COMPLIANCE_STATUSES = new Set<ComplianceStatus>([
  'safe',
  'caution_half_risk',
  'daily_profit_locked',
  'entry_halted',
  'emergency_flatten',
  'breached',
]);

function safeComplianceStatus(raw: string): ComplianceStatus {
  return VALID_COMPLIANCE_STATUSES.has(raw as ComplianceStatus)
    ? (raw as ComplianceStatus)
    : 'entry_halted';
}

export function App() {
  const [view, setView] = useState<ViewId>('command');
  const [accounts, setAccounts] = useState(SAMPLE_ACCOUNTS);
  const [selectedAccountId, setSelectedAccountId] = useState(SAMPLE_ACCOUNTS[0]?.id ?? '');
  const [tickets, setTickets] = useState(SAMPLE_TICKETS);
  const [killSwitchOpen, setKillSwitchOpen] = useState(false);
  const [clearKillSwitchOpen, setClearKillSwitchOpen] = useState(false);
  const [killSwitchActive, setKillSwitchActive] = useState(false);
  const [pendingManualTicket, setPendingManualTicket] = useState<SignalTicketItem | null>(null);
  const [statusNotice, setStatusNotice] = useState<string | null>(null);
  const latestReqIdRef = useRef(0);
  const [serverHealth, setServerHealth] = useState<ServerHealthSnapshot | null>(null);
  const [auditEvents, setAuditEvents] = useState<LiveAuditEventDto[]>([]);
  const [liveRuns, setLiveRuns] = useState<LiveBacktestRunDto[]>([]);
  const [exportedFiles, setExportedFiles] = useState<string[]>([]);
  const [lastExportAtUtc, setLastExportAtUtc] = useState<string>('');

  const activeAccount =
    accounts.find((acc) => acc.id === selectedAccountId) ?? accounts[0] ?? SAMPLE_ACCOUNTS[0];
  const isPreview = serverHealth === null;
  const bridgeConnected = serverHealth?.bridgeStatus === 'connected';
  const liveOpsMeta = {
    generatedAtUtc: lastExportAtUtc,
    bridgeStatus: bridgeConnected ? ('online_demo' as const) : ('disconnected' as const),
    heartbeatAgeSec: 0,
    newsCalendarStatus: serverHealth?.newsStatus === 'fresh' ? ('fresh' as const) : ('stale' as const),
    dbStatus: 'healthy_wal' as const,
    snapshotFiles: exportedFiles,
  };

  const refreshLiveState = useCallback(
    async (signal?: AbortSignal) => {
      const reqId = ++latestReqIdRef.current;
      const health = await fetchServerHealth(signal);
      if (signal?.aborted || reqId !== latestReqIdRef.current) {
        return;
      }
      setServerHealth(health);
      if (!health) {
        return;
      }
      const [comp, audit, runs] = await Promise.all([
        fetchLiveCompliance(selectedAccountId, signal),
        fetchAuditLog(40, signal),
        fetchQuantRuns(signal),
      ]);
      if (signal?.aborted || reqId !== latestReqIdRef.current) {
        return;
      }
      if (audit) {
        setAuditEvents(audit);
      }
      if (runs) {
        setLiveRuns(runs);
      }
      if (comp) {
        setKillSwitchActive(comp.kill_switch_active);
        setAccounts((prev) =>
          prev.map((acc) =>
            acc.id === comp.account_id
              ? {
                  ...acc,
                  name: comp.account_name,
                  resetTimezone: comp.reset_timezone,
                  sodEquity: comp.sod_equity,
                  equity: comp.current_equity,
                  highWaterMark: comp.high_water_mark,
                  trailingFloor: comp.trailing_floor_usd,
                  trailingLocked: comp.trailing_locked,
                  dailyLossUsedUsd: comp.daily_loss_used_usd,
                  overallDdUsedPct: comp.overall_dd_used_pct,
                  bestDaySharePct: comp.best_day_share_pct,
                  dailyProfitLocked: comp.daily_profit_locked,
                  qualifyingDays: comp.qualifying_days,
                  requiredQualifyingDays: comp.required_qualifying_days,
                  minDayProfitUsd: comp.min_day_profit_usd,
                  riskMultiplier: comp.risk_multiplier,
                  status: safeComplianceStatus(comp.status),
                  // Optional Wave 5A Lucid Futures fields
                  ...(comp.drawdown_mode !== undefined ? { drawdownMode: comp.drawdown_mode } : {}),
                  ...(comp.daily_loss_kind !== undefined
                    ? { dailyLossKind: comp.daily_loss_kind }
                    : {}),
                  ...(comp.active_daily_loss_limit_usd !== undefined
                    ? { activeDailyLossLimitUsd: comp.active_daily_loss_limit_usd }
                    : {}),
                  ...(comp.soft_dll_tripped !== undefined
                    ? { softDllTripped: comp.soft_dll_tripped }
                    : {}),
                  ...(comp.eod_balance_hwm !== undefined
                    ? { eodBalanceHwm: comp.eod_balance_hwm }
                    : {}),
                  ...(comp.mll_locked_at_usd !== undefined
                    ? { mllLockedAtUsd: comp.mll_locked_at_usd }
                    : {}),
                  ...(comp.scaling_cap_micros !== undefined
                    ? { scalingCapMicros: comp.scaling_cap_micros }
                    : {}),
                  ...(comp.micro_equivalent_used !== undefined
                    ? { microEquivalentUsed: comp.micro_equivalent_used }
                    : {}),
                  ...(comp.in_entry_halt_window !== undefined
                    ? { inEntryHaltWindow: comp.in_entry_halt_window }
                    : {}),
                  ...(comp.in_force_flat_window !== undefined
                    ? { inForceFlatWindow: comp.in_force_flat_window }
                    : {}),
                  ...(comp.seconds_until_flat_cutoff !== undefined
                    ? { secondsUntilFlatCutoff: comp.seconds_until_flat_cutoff }
                    : {}),
                  ...(comp.consistency_enabled !== undefined
                    ? { consistencyEnabled: comp.consistency_enabled }
                    : {}),
                  ...(comp.lifetime_best_day_share_pct !== undefined
                    ? { lifetimeBestDaySharePct: comp.lifetime_best_day_share_pct }
                    : {}),
                  ...(comp.payout_buffer_met !== undefined
                    ? { payoutBufferMet: comp.payout_buffer_met }
                    : {}),
                  ...(comp.withdrawable_payout_usd !== undefined
                    ? { withdrawablePayoutUsd: comp.withdrawable_payout_usd }
                    : {}),
                  ...(comp.payout_count !== undefined ? { payoutCount: comp.payout_count } : {}),
                  ...(comp.eval_passed !== undefined ? { evalPassed: comp.eval_passed } : {}),
                  ...(comp.microscalp_profit_share_pct !== undefined
                    ? { microscalpProfitSharePct: comp.microscalp_profit_share_pct }
                    : {}),
                  ...(comp.microscalp_halt_latched !== undefined
                    ? { microscalpHaltLatched: comp.microscalp_halt_latched }
                    : {}),
                  ...(comp.days_until_inactivity_deletion !== undefined
                    ? { daysUntilInactivityDeletion: comp.days_until_inactivity_deletion }
                    : {}),
                  ...(comp.broker_kind !== undefined ? { brokerKind: comp.broker_kind } : {}),
                  ...(comp.correlation_group !== undefined
                    ? { correlationGroup: comp.correlation_group }
                    : {}),
                  ...(comp.anti_hedging_blocked_groups !== undefined
                    ? { antiHedgingBlockedGroups: comp.anti_hedging_blocked_groups }
                    : {}),
                }
              : acc,
          ),
        );
      }
    },
    [selectedAccountId],
  );

  useEffect(() => {
    const match = NAV_ITEMS.find((item) => item.id === view);
    document.title = `${match?.pageTitle ?? 'Command Center'} | ProtoGen Operating Center`;
  }, [view]);

  useEffect(() => {
    const controller = new AbortController();
    void refreshLiveState(controller.signal);
    const timer = window.setInterval(() => {
      void refreshLiveState(controller.signal);
    }, 5000);
    const disconnectWs = connectServerEvents(() => {
      void refreshLiveState(controller.signal);
    });
    return () => {
      window.clearInterval(timer);
      disconnectWs();
      controller.abort();
    };
  }, [refreshLiveState]);

  function handleConfirmKillSwitch() {
    setKillSwitchOpen(false);
    if (!activeAccount) {
      return;
    }
    void postKillSwitch(activeAccount.id, true, 'Operator engaged kill switch from UI').then(
      (saved) => {
        if (saved) {
          setKillSwitchActive(true);
          setAccounts((prev) =>
            prev.map((acc) =>
              acc.id === activeAccount.id
                ? { ...acc, status: 'entry_halted', riskMultiplier: '0.00' }
                : acc,
            ),
          );
          setStatusNotice(
            `Kill switch engaged for ${activeAccount.name} and persisted to SQLite.`,
          );
          void refreshLiveState();
        } else if (serverHealth === null) {
          setKillSwitchActive(true);
          setAccounts((prev) =>
            prev.map((acc) =>
              acc.id === activeAccount.id
                ? { ...acc, status: 'entry_halted', riskMultiplier: '0.00' }
                : acc,
            ),
          );
          setStatusNotice(
            `Kill switch engaged in preview mode for ${activeAccount.name} (pg-server unreachable).`,
          );
        } else {
          setStatusNotice(
            `ERROR: Failed to persist kill switch for ${activeAccount.name}. Check pg-server logs.`,
          );
        }
      },
    );
  }

  function handleClearKillSwitch() {
    setClearKillSwitchOpen(true);
  }

  function handleConfirmClearKillSwitch() {
    setClearKillSwitchOpen(false);
    if (!activeAccount) {
      return;
    }
    void postKillSwitch(activeAccount.id, false, 'Operator cleared kill switch from UI').then(
      (saved) => {
        if (saved) {
          setKillSwitchActive(false);
          setStatusNotice(`Kill switch cleared for ${activeAccount.name}.`);
          void refreshLiveState();
        } else {
          setStatusNotice(
            `ERROR: Failed to clear kill switch for ${activeAccount.name}. Remaining halted.`,
          );
        }
      },
    );
  }

  function handleConfirmNewsClear() {
    void putNewsConfirmedEmpty().then((ok) => {
      if (ok) {
        setStatusNotice('News calendar marked fresh (operator confirmed clear for 24h).');
        void refreshLiveState();
      }
    });
  }

  function handleExportBrief() {
    void postExportBrief().then((result) => {
      if (result) {
        setExportedFiles([result.jsonPath, result.mdPath]);
        setLastExportAtUtc(result.generatedAtUtc);
        setStatusNotice(`Exported ${result.jsonPath} and ${result.mdPath}.`);
        void refreshLiveState();
      } else {
        setStatusNotice('Daily brief preview generated (pg-server offline).');
      }
    });
  }

  async function handleRunQuant(payload: LiveQuantRunPayload) {
    const res = await postQuantRun(payload);
    if (res.ok) {
      void refreshLiveState();
    }
    return res;
  }

  function handleConfirmManualTicket() {
    const target = pendingManualTicket;
    setPendingManualTicket(null);
    if (!target) {
      return;
    }
    setTickets((prev) =>
      prev.map((item) => (item.id === target.id ? { ...item, status: 'approved_manual' } : item)),
    );
    setStatusNotice(
      `Logged manual ${target.direction} ${target.symbol} (${target.finalLotSize} ${target.assetClass === 'futures' ? 'ct' : 'lots'}, ${formatUsd(target.actualRiskUsd)} risk).`,
    );
  }

  function handleSkipTicket(ticketId: string) {
    setTickets((prev) =>
      prev.map((item) => (item.id === ticketId ? { ...item, status: 'skipped' } : item)),
    );
    setStatusNotice('Ticket skipped.');
  }

  if (!activeAccount) {
    return null;
  }

  return (
    <div className="min-h-screen bg-[var(--bg-canvas)] text-[var(--ink-primary)] lg:flex">
      <a href="#main-heading" className="skip-link visually-hidden">
        Skip to main content
      </a>

      <aside className="border-b border-[var(--border-hair)] bg-[var(--bg-surface)] lg:flex lg:w-56 lg:shrink-0 lg:flex-col lg:border-b-0 lg:border-r">
        <div className="flex items-center justify-between px-4 py-4 lg:block">
          <div>
            <div className="text-base font-bold tracking-tight text-[var(--ink-primary)]">
              ProtoGen
            </div>
            <div className="text-xs text-[var(--ink-secondary)]">Prop-firm operating center</div>
          </div>
          <span
            className={`mt-0 rounded border px-2 py-0.5 text-[11px] font-semibold uppercase tracking-wide lg:mt-2 lg:inline-block ${
              serverHealth
                ? 'border-[var(--safe-border)] bg-[var(--safe-bg)] text-[var(--safe-fg)]'
                : 'border-[var(--caution-border)] bg-[var(--caution-bg)] text-[var(--caution-fg)]'
            }`}
          >
            {serverHealth ? 'Live SQLite API' : 'SAMPLE PREVIEW'}
          </span>
        </div>

        <nav aria-label="Primary" className="overflow-x-auto px-2 pb-3 lg:flex-1 lg:px-3 lg:py-2">
          <ul className="flex gap-1 lg:flex-col">
            {NAV_ITEMS.map((item) => {
              const Icon = item.icon;
              const isCurrent = view === item.id;
              return (
                <li key={item.id} className="shrink-0">
                  <button
                    type="button"
                    aria-current={isCurrent ? 'page' : undefined}
                    onClick={() => setView(item.id)}
                    className={`flex w-full items-center gap-2.5 rounded-md px-3 py-2 text-sm font-medium transition-colors ${
                      isCurrent
                        ? 'bg-[var(--accent-brand-soft)] text-[var(--accent-brand)]'
                        : 'text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    <Icon className="h-4 w-4 shrink-0" aria-hidden="true" />
                    <span>{item.label}</span>
                  </button>
                </li>
              );
            })}
          </ul>
        </nav>

        <div className="hidden border-t border-[var(--border-hair)] px-4 py-3 text-xs text-[var(--ink-secondary)] lg:block">
          <div>Localhost browser mode</div>
          <div className="mt-0.5 font-num">
            {serverHealth
              ? `pg-server: online (${serverHealth.dbMode})`
              : 'pg-server: offline (preview)'}
          </div>
        </div>
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="sticky top-0 z-10 flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-hair)] bg-[var(--bg-surface)] px-5 py-3">
          <div className="flex flex-wrap items-center gap-2.5">
            <label htmlFor="account-select" className="text-xs font-medium text-[var(--ink-secondary)]">
              Account
            </label>
            <select
              id="account-select"
              value={activeAccount.id}
              onChange={(e) => setSelectedAccountId(e.target.value)}
              className="rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-sm font-medium text-[var(--ink-primary)]"
            >
              {accounts.map((acc) => (
                <option key={acc.id} value={acc.id}>
                  {acc.name} — {acc.firm} ({accountPhaseLabel(acc.programType)})
                </option>
              ))}
            </select>
            <PhaseBadge programType={activeAccount.programType} />
            <BrokerBadge
              brokerKind={activeAccount.brokerKind}
              bridgeConnected={bridgeConnected}
              isPreview={isPreview}
            />
            {isPreview && (
              <span className="hidden rounded border border-[var(--caution-border)] bg-[var(--caution-bg)] px-1.5 py-0.5 text-[11px] font-semibold uppercase tracking-wide text-[var(--caution-fg)] sm:inline">
                SAMPLE PREVIEW
              </span>
            )}
          </div>

          <button
            type="button"
            onClick={() => setKillSwitchOpen(true)}
            className="inline-flex items-center gap-1.5 rounded-md border border-[var(--halt-border)] bg-[var(--halt-bg)] px-3 py-1.5 text-sm font-semibold text-[var(--halt-fg)] hover:bg-[#fee2e2]"
          >
            <ShieldAlert className="h-4 w-4" aria-hidden="true" />
            {killSwitchActive ? 'Kill switch active' : 'Kill switch'}
          </button>
        </header>

        <main className="mx-auto w-full max-w-7xl flex-1 p-5">
          {statusNotice && (
            <div
              role="status"
              className="mb-4 flex items-center justify-between gap-3 rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-4 py-2.5 text-sm text-[var(--ink-primary)]"
            >
              <span>{statusNotice}</span>
              <button
                type="button"
                onClick={() => setStatusNotice(null)}
                className="text-xs font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
              >
                Dismiss
              </button>
            </div>
          )}

          {view === 'command' && (
            <CommandCenterView
              account={activeAccount}
              news={isPreview ? SAMPLE_NEWS : []}
              tickets={isPreview ? tickets : tickets.filter((t) => !SAMPLE_TICKETS.some((s) => s.id === t.id))}
              bridgeConnected={bridgeConnected}
              isPreview={isPreview}
              onNavigateSignals={() => setView('signals')}
            />
          )}
          {view === 'signals' && (
            <SignalDeskView
              tickets={isPreview ? tickets : tickets.filter((t) => !SAMPLE_TICKETS.some((s) => s.id === t.id))}
              onApproveManual={(ticket) => setPendingManualTicket(ticket)}
              onSkip={handleSkipTicket}
            />
          )}
          {view === 'accounts' && (
            <AccountsPayoutView
              accounts={accounts}
              selectedAccountId={activeAccount.id}
              bridgeConnected={bridgeConnected}
              isPreview={isPreview}
              onSelectAccount={(id) => setSelectedAccountId(id)}
            />
          )}
          {view === 'attribution' && (
            <AttributionView rows={isPreview ? SAMPLE_ATTRIBUTION : []} />
          )}
          {view === 'quant' && (
            <QuantLabView
              strategies={isPreview ? SAMPLE_STRATEGIES : []}
              liveOnline={serverHealth !== null}
              liveRuns={liveRuns}
              onRunEvaluation={handleRunQuant}
            />
          )}
          {view === 'ops' && (
            <OpsBridgeView
              account={activeAccount}
              meta={isPreview ? SAMPLE_OPS_META : liveOpsMeta}
              serverHealth={serverHealth}
              auditEvents={auditEvents}
              killSwitchActive={killSwitchActive}
              onClearKillSwitch={handleClearKillSwitch}
              onConfirmNewsClear={handleConfirmNewsClear}
              onExportBrief={handleExportBrief}
            />
          )}
        </main>
      </div>

      <ConfirmDialog
        open={killSwitchOpen}
        title={`Halt new entries on ${activeAccount.name}?`}
        description="This persists the halt in SQLite across restarts and sets the risk multiplier to 0.00x. Existing broker-side Stop-Losses remain active."
        confirmLabel="Halt entries"
        cancelLabel="Cancel"
        destructive
        onConfirm={handleConfirmKillSwitch}
        onCancel={() => setKillSwitchOpen(false)}
      />

      <ConfirmDialog
        open={clearKillSwitchOpen}
        title={`Clear kill switch on ${activeAccount.name}?`}
        description="Confirm that broker state, daily loss room, and news status are safe before re-enabling new entries."
        confirmLabel="Clear kill switch"
        cancelLabel="Keep halted"
        onConfirm={handleConfirmClearKillSwitch}
        onCancel={() => setClearKillSwitchOpen(false)}
      />

      <ConfirmDialog
        open={pendingManualTicket !== null}
        title={
          pendingManualTicket
            ? `Log manual ${pendingManualTicket.direction} ${pendingManualTicket.symbol}?`
            : 'Log manual ticket'
        }
        description={
          pendingManualTicket
            ? `Confirm ${pendingManualTicket.finalLotSize} ${pendingManualTicket.assetClass === 'futures' ? 'contract(s)' : 'lots'} with exact floored risk ${formatUsd(pendingManualTicket.actualRiskUsd)}. This records a manual journal entry only and never sends a broker order.`
            : ''
        }
        confirmLabel="Confirm log"
        cancelLabel="Cancel"
        onConfirm={handleConfirmManualTicket}
        onCancel={() => setPendingManualTicket(null)}
      />
    </div>
  );
}
