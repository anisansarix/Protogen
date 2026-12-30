import { useCallback, useEffect, useRef, useState } from 'react';
import {
  Activity,
  BarChart3,
  Briefcase,
  FlaskConical,
  LayoutDashboard,
  Menu,
  Radio,
  ServerOff,
  ShieldAlert,
  X,
} from 'lucide-react';
import { Alert, AlertAction, AlertDescription } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from '@/components/ui/empty';
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Separator } from '@/components/ui/separator';
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
  SheetTrigger,
} from '@/components/ui/sheet';
import { ConfirmDialog } from '@/components/ConfirmDialog';
import { BrokerBadge, SemanticBadge } from '@/components/StatusBadge';
import { ThemeQuickToggle, ThemeSegmentedControl } from '@/components/ThemeToggle';
import {
  SAMPLE_ACCOUNTS,
  SAMPLE_ATTRIBUTION,
  SAMPLE_NEWS,
  SAMPLE_OPS_META,
  SAMPLE_STRATEGIES,
  SAMPLE_TICKETS,
} from '@/data/sampleState';
import {
  fetchAttribution,
  fetchAuditLog,
  fetchLiveAccounts,
  fetchLiveCompliance,
  fetchQuantRuns,
  fetchServerHealth,
  postExportBrief,
  postKillSwitch,
  postQuantRun,
  putNewsConfirmedEmpty,
  type LiveAccountDto,
  type LiveAuditEventDto,
  type LiveBacktestRunDto,
  type LiveQuantRunPayload,
  type ServerHealthSnapshot,
} from '@/lib/api';
import { accountPhaseLabel, formatUsd } from '@/lib/format';
import { connectServerEvents } from '@/lib/ws';
import type {
  AccountSummary,
  AttributionRow,
  BrokerKind,
  ComplianceStatus,
  Currency,
  ExecutionMode,
  ProgramType,
  SignalTicketItem,
} from '@/types/domain';
import { AccountsPayoutView } from '@/views/AccountsPayoutView';
import { AttributionView } from '@/views/AttributionView';
import { CommandCenterView } from '@/views/CommandCenterView';
import { OpsBridgeView } from '@/views/OpsBridgeView';
import { QuantLabView } from '@/views/QuantLabView';
import { SignalDeskView } from '@/views/SignalDeskView';

type ViewId = 'command' | 'signals' | 'accounts' | 'attribution' | 'quant' | 'ops';

interface NavItem {
  id: ViewId;
  label: string;
  icon: typeof LayoutDashboard;
}

const NAV_ITEMS: NavItem[] = [
  { id: 'command', label: 'Overview', icon: LayoutDashboard },
  { id: 'signals', label: 'Signals', icon: Activity },
  { id: 'accounts', label: 'Accounts', icon: Briefcase },
  { id: 'attribution', label: 'Attribution', icon: BarChart3 },
  { id: 'quant', label: 'Quant Lab', icon: FlaskConical },
  { id: 'ops', label: 'Ops', icon: Radio },
];

const VIEW_TITLES: Record<ViewId, string> = {
  command: 'Overview',
  signals: 'Signals',
  accounts: 'Accounts',
  attribution: 'Attribution',
  quant: 'Quant Lab',
  ops: 'Ops',
};

const VALID_COMPLIANCE_STATUSES = new Set<ComplianceStatus>([
  'safe',
  'caution_half_risk',
  'daily_profit_locked',
  'entry_halted',
  'emergency_flatten',
  'breached',
]);

const ZERO_EXPOSURE: Record<Currency, string> = {
  USD: '0.0000',
  EUR: '0.0000',
  GBP: '0.0000',
  JPY: '0.0000',
  AUD: '0.0000',
  CAD: '0.0000',
  CHF: '0.0000',
  NZD: '0.0000',
  XAU: '0.0000',
  XAG: '0.0000',
};

function safeComplianceStatus(raw: string): ComplianceStatus {
  return VALID_COMPLIANCE_STATUSES.has(raw as ComplianceStatus)
    ? (raw as ComplianceStatus)
    : 'entry_halted';
}

function safeProgramType(raw: string): ProgramType {
  if (
    raw === 'futures_eval' ||
    raw === 'futures_funded' ||
    raw === 'instant' ||
    raw === 'one_step' ||
    raw === 'two_step'
  ) {
    return raw;
  }
  return 'instant';
}

function safeBrokerKind(raw: string): BrokerKind {
  if (raw === 'mt5' || raw === 'nt8' || raw === 'sim') {
    return raw;
  }
  return 'mt5';
}

function safeExecutionMode(raw: string): ExecutionMode {
  if (raw === 'demo' || raw === 'live' || raw === 'signal_only') {
    return raw;
  }
  return 'demo';
}

function dtoToAccountSummary(dto: LiveAccountDto): AccountSummary {
  const isFutures =
    dto.program_type === 'futures_eval' || dto.program_type === 'futures_funded';
  return {
    id: dto.id,
    name: dto.name,
    firm: dto.firm,
    programType: safeProgramType(dto.program_type),
    brokerKind: safeBrokerKind(dto.broker_kind),
    executionMode: safeExecutionMode(dto.execution_mode),
    mt5Login: dto.mt5_login,
    mt5Server: dto.mt5_server,
    resetTimezone: dto.reset_timezone,
    initialBalance: dto.initial_balance,
    balance: dto.initial_balance,
    equity: dto.initial_balance,
    sodEquity: dto.initial_balance,
    highWaterMark: dto.initial_balance,
    trailingFloor: '0.00',
    trailingLocked: false,
    dailyLossUsedUsd: '0.00',
    dailyLossLimitUsd: isFutures ? '1200.00' : '750.00',
    dailyLossUsedPct: '0.0000',
    dailyLossEntryHaltPct: '0.0150',
    dailyLossFlattenPct: '0.0250',
    overallDdUsedUsd: '0.00',
    overallDdLimitUsd: isFutures ? '2000.00' : '1500.00',
    overallDdUsedPct: '0.0000',
    todayProfitUsd: '0.00',
    dailyProfitCapUsd: '225.00',
    dailyProfitLocked: false,
    totalProfitUsd: '0.00',
    targetPayoutProfitUsd: '1500.00',
    bestDayProfitUsd: '0.00',
    bestDaySharePct: '0.0000',
    maxDaySharePct: '0.1500',
    qualifyingDays: 0,
    requiredQualifyingDays: isFutures ? 5 : 7,
    minDayProfitUsd: isFutures ? '150.00' : '62.50',
    status: 'safe',
    riskMultiplier: '1.00',
    maxCurrencyExposurePct: '0.0050',
    maxTotalOpenRiskPct: '0.0100',
    maxOpenPositions: 3,
    openPositionsCount: 0,
    netExposureByCurrency: { ...ZERO_EXPOSURE },
    newsBlackoutEnabled: !isFutures,
  };
}

function SidebarBrand({
  live,
  preview,
}: {
  live: boolean;
  preview: boolean;
}) {
  return (
    <div className="flex items-center justify-between gap-2">
      <div className="flex items-center gap-2.5">
        <div className="flex size-7 shrink-0 items-center justify-center rounded-md bg-primary text-xs font-bold text-primary-foreground">
          PG
        </div>
        <span className="text-sm font-semibold tracking-tight text-sidebar-foreground">
          ProtoGen
        </span>
      </div>
      <SemanticBadge tone={live ? 'safe' : preview ? 'caution' : 'halt'} dot>
        {live ? 'Live' : preview ? 'Sample' : 'Offline'}
      </SemanticBadge>
    </div>
  );
}

function SidebarNav({
  view,
  onSelect,
}: {
  view: ViewId;
  onSelect: (next: ViewId) => void;
}) {
  return (
    <nav aria-label="Primary" className="flex flex-col gap-0.5">
      {NAV_ITEMS.map((item) => {
        const Icon = item.icon;
        const isCurrent = view === item.id;
        return (
          <button
            key={item.id}
            type="button"
            aria-current={isCurrent ? 'page' : undefined}
            onClick={() => onSelect(item.id)}
            className={
              isCurrent
                ? 'flex w-full items-center gap-2.5 rounded-md bg-sidebar-accent px-2.5 py-2 text-xs font-medium text-sidebar-accent-foreground ring-1 ring-sidebar-primary/40 transition-colors'
                : 'flex w-full items-center gap-2.5 rounded-md px-2.5 py-2 text-xs font-medium text-sidebar-foreground/75 transition-colors hover:bg-sidebar-accent hover:text-sidebar-accent-foreground'
            }
          >
            <Icon
              className={
                isCurrent ? 'size-4 shrink-0 text-sidebar-primary' : 'size-4 shrink-0'
              }
              aria-hidden="true"
            />
            <span className="truncate">{item.label}</span>
          </button>
        );
      })}
    </nav>
  );
}

export function App() {
  const [view, setView] = useState<ViewId>('command');
  const [mobileNavOpen, setMobileNavOpen] = useState(false);
  const [demoPreview, setDemoPreview] = useState(false);
  const [accounts, setAccounts] = useState<AccountSummary[]>([]);
  const [selectedAccountId, setSelectedAccountId] = useState('');
  const [tickets, setTickets] = useState<SignalTicketItem[]>([]);
  const [attributionRows, setAttributionRows] = useState<AttributionRow[]>([]);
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

  const isLive = serverHealth !== null;
  const isSampleMode = !isLive && demoPreview;
  const effectiveAccounts = isSampleMode ? SAMPLE_ACCOUNTS : accounts;
  const activeAccount =
    effectiveAccounts.find((acc) => acc.id === selectedAccountId) ?? effectiveAccounts[0] ?? null;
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

      const [liveAccs, audit, runs, pairAttr, sessAttr] = await Promise.all([
        fetchLiveAccounts(signal),
        fetchAuditLog(40, signal),
        fetchQuantRuns(signal),
        fetchAttribution('pair', 30, signal),
        fetchAttribution('session', 30, signal),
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
      const nextAttr: AttributionRow[] = [
        ...(pairAttr ?? []).map((r) => ({
          id: `pair-${r.bucket}`,
          group: r.bucket,
          bucket: 'pair' as const,
          trades: r.trades,
          winRatePct: r.win_rate,
          profitFactor: r.profit_factor,
          expectancyR: r.avg_r,
          netPnlUsd: r.net_pnl_usd,
          avgSlippagePips: '0.0',
        })),
        ...(sessAttr ?? []).map((r) => ({
          id: `session-${r.bucket}`,
          group: r.bucket,
          bucket: 'session' as const,
          trades: r.trades,
          winRatePct: r.win_rate,
          profitFactor: r.profit_factor,
          expectancyR: r.avg_r,
          netPnlUsd: r.net_pnl_usd,
          avgSlippagePips: '0.0',
        })),
      ];
      setAttributionRows(nextAttr);

      if (liveAccs) {
        const mapped = liveAccs.map(dtoToAccountSummary);
        setAccounts((prev) =>
          mapped.map((fresh) => {
            const existing = prev.find((p) => p.id === fresh.id);
            return existing ? { ...existing, ...fresh, equity: existing.equity } : fresh;
          }),
        );
        const targetId =
          selectedAccountId && mapped.some((a) => a.id === selectedAccountId)
            ? selectedAccountId
            : mapped[0]?.id ?? '';
        if (targetId && targetId !== selectedAccountId) {
          setSelectedAccountId(targetId);
        }
        if (targetId) {
          const comp = await fetchLiveCompliance(targetId, signal);
          if (signal?.aborted || reqId !== latestReqIdRef.current || !comp) {
            return;
          }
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
                    netExposureByCurrency: {
                      ...ZERO_EXPOSURE,
                      ...(comp.net_exposure as Partial<Record<Currency, string>>),
                    },
                    ...(comp.drawdown_mode !== undefined
                      ? { drawdownMode: comp.drawdown_mode }
                      : {}),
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
      }
    },
    [selectedAccountId],
  );

  useEffect(() => {
    const controller = new AbortController();
    void refreshLiveState(controller.signal);
    const disconnect = connectServerEvents(() => {
      void refreshLiveState(controller.signal);
    });
    const interval = window.setInterval(() => {
      void refreshLiveState(controller.signal);
    }, 5000);
    return () => {
      controller.abort();
      disconnect();
      window.clearInterval(interval);
    };
  }, [refreshLiveState]);

  const didMountRef = useRef(false);
  useEffect(() => {
    document.title = `${VIEW_TITLES[view]} | ProtoGen`;
    if (!didMountRef.current) {
      didMountRef.current = true;
      return;
    }
    const heading = document.getElementById('main-heading');
    heading?.focus({ preventScroll: true });
  }, [view]);

  function handleSelectView(next: ViewId) {
    setView(next);
    setMobileNavOpen(false);
  }

  function handleConfirmKillSwitch() {
    setKillSwitchOpen(false);
    if (!activeAccount) {
      return;
    }
    if (isSampleMode) {
      setKillSwitchActive(true);
      setStatusNotice(`Sample mode: kill switch toggled for ${activeAccount.name}.`);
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
          setStatusNotice(`Kill switch active on ${activeAccount.name}.`);
          void refreshLiveState();
        } else {
          setStatusNotice('Failed to persist kill switch. Check API token and connection.');
        }
      },
    );
  }

  function handleConfirmClearKillSwitch() {
    setClearKillSwitchOpen(false);
    if (!activeAccount) {
      return;
    }
    if (isSampleMode) {
      setKillSwitchActive(false);
      setStatusNotice(`Sample mode: kill switch cleared for ${activeAccount.name}.`);
      return;
    }
    void postKillSwitch(activeAccount.id, false, 'Operator cleared kill switch from UI').then(
      (saved) => {
        if (saved) {
          setKillSwitchActive(false);
          setStatusNotice(`Kill switch cleared on ${activeAccount.name}.`);
          void refreshLiveState();
        } else {
          setStatusNotice('Failed to clear kill switch. Account remains halted.');
        }
      },
    );
  }

  function handleConfirmNewsClear() {
    void putNewsConfirmedEmpty().then((ok) => {
      if (ok) {
        setStatusNotice('News calendar marked clear for 24h.');
        void refreshLiveState();
      } else {
        setStatusNotice('Failed to update news calendar. Check API token.');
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
        setStatusNotice('Brief export requires pg-server online.');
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
    if (isSampleMode) {
      setStatusNotice(`Sample mode: logged ${target.symbol}.`);
      return;
    }
    setTickets((prev) =>
      prev.map((item) => (item.id === target.id ? { ...item, status: 'approved_manual' } : item)),
    );
    setStatusNotice(`Logged ${target.symbol}.`);
  }

  function handleSkipTicket(ticketId: string) {
    if (isSampleMode) {
      setStatusNotice('Sample mode: ticket skipped.');
      return;
    }
    setTickets((prev) =>
      prev.map((item) => (item.id === ticketId ? { ...item, status: 'skipped' } : item)),
    );
  }

  const effectiveTickets = isSampleMode ? SAMPLE_TICKETS : tickets;
  const effectiveNews = isSampleMode ? SAMPLE_NEWS : [];
  const effectiveAttribution = isSampleMode ? SAMPLE_ATTRIBUTION : attributionRows;
  const effectiveStrategies = isSampleMode ? SAMPLE_STRATEGIES : [];
  const effectiveOpsMeta = isSampleMode ? SAMPLE_OPS_META : liveOpsMeta;

  const renderEmptyServerState = (
    <Empty className="my-8 border bg-card py-14">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <ServerOff aria-hidden="true" />
        </EmptyMedia>
        <EmptyTitle>
          {isLive ? 'No accounts configured yet' : 'pg-server is offline'}
        </EmptyTitle>
        <EmptyDescription>
          {isLive
            ? 'Add a prop-firm account via the REST API to populate live compliance gauges and exposure.'
            : 'Start the local server to view real accounts, compliance limits, and trade history.'}
        </EmptyDescription>
      </EmptyHeader>
      {!isLive && (
        <EmptyContent className="flex flex-col items-center gap-3">
          <code className="rounded-md border bg-muted px-3 py-1.5 font-num text-xs text-foreground">
            scripts\start_protogen.ps1
          </code>
          <Button variant="outline" size="sm" onClick={() => setDemoPreview(true)}>
            Preview sample layout
          </Button>
        </EmptyContent>
      )}
    </Empty>
  );

  return (
    <div className="min-h-screen bg-canvas text-foreground lg:flex">
      <a href="#main-heading" className="skip-link visually-hidden">
        Skip to main content
      </a>

      {/* Desktop sticky sidebar */}
      <aside className="hidden border-r border-sidebar-border bg-sidebar lg:sticky lg:top-0 lg:flex lg:h-screen lg:w-56 lg:shrink-0 lg:flex-col lg:overflow-y-auto">
        <div className="p-4">
          <SidebarBrand live={isLive} preview={isSampleMode} />
        </div>
        <Separator />
        <div className="flex-1 p-3">
          <SidebarNav view={view} onSelect={handleSelectView} />
        </div>
        <Separator />
        <div className="p-4">
          <ThemeSegmentedControl />
        </div>
      </aside>

      {/* Main workspace */}
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="sticky top-0 z-20 flex h-14 items-center justify-between gap-2 border-b bg-background px-3 lg:px-6">
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <Sheet open={mobileNavOpen} onOpenChange={setMobileNavOpen}>
              <SheetTrigger
                render={
                  <Button
                    variant="outline"
                    size="icon"
                    className="shrink-0 lg:hidden"
                    aria-label="Open navigation menu"
                  />
                }
              >
                <Menu aria-hidden="true" />
              </SheetTrigger>
              <SheetContent side="left" className="w-60 bg-sidebar p-0 text-sidebar-foreground">
                <SheetHeader className="border-b border-sidebar-border p-4">
                  <SheetTitle className="sr-only">ProtoGen navigation</SheetTitle>
                  <SheetDescription className="sr-only">
                    Navigate between views and switch themes.
                  </SheetDescription>
                  <SidebarBrand live={isLive} preview={isSampleMode} />
                </SheetHeader>
                <div className="flex-1 p-3">
                  <SidebarNav view={view} onSelect={handleSelectView} />
                </div>
                <Separator />
                <div className="p-4">
                  <ThemeSegmentedControl />
                </div>
              </SheetContent>
            </Sheet>

            {activeAccount ? (
              <>
                <Select
                  value={activeAccount.id}
                  onValueChange={(next) => {
                    if (next) {
                      setSelectedAccountId(next);
                    }
                  }}
                >
                  <SelectTrigger
                    aria-label="Active account"
                    className="min-w-0 flex-1 sm:flex-none sm:min-w-56"
                  >
                    <SelectValue>
                      <span className="truncate">
                        {activeAccount.name} ({accountPhaseLabel(activeAccount.programType)})
                      </span>
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {effectiveAccounts.map((acc) => (
                        <SelectItem key={acc.id} value={acc.id}>
                          {acc.name} — {acc.firm} ({accountPhaseLabel(acc.programType)})
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>

                <div className="hidden items-center gap-1.5 md:flex">
                  <BrokerBadge
                    brokerKind={activeAccount.brokerKind}
                    bridgeConnected={bridgeConnected}
                    isPreview={isSampleMode}
                    executionMode={activeAccount.executionMode}
                  />
                </div>
              </>
            ) : (
              <span className="truncate text-sm font-medium text-foreground">
                {VIEW_TITLES[view]}
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <ThemeQuickToggle />
            {activeAccount && (
              <Button
                variant="destructive"
                onClick={() => setKillSwitchOpen(true)}
                aria-label={killSwitchActive ? 'Kill switch active' : 'Engage kill switch'}
              >
                <ShieldAlert data-icon="inline-start" aria-hidden="true" />
                <span className="hidden sm:inline">
                  {killSwitchActive ? 'Halted' : 'Kill switch'}
                </span>
                <span className="sm:hidden">Halt</span>
              </Button>
            )}
          </div>
        </header>

        <main className="mx-auto flex w-full max-w-6xl flex-1 flex-col gap-4 p-4 lg:p-6">
          {isSampleMode && (
            <Alert className="border-caution-border bg-caution-surface text-caution">
              <AlertDescription className="text-caution">
                Viewing sample data (pg-server offline).
              </AlertDescription>
              <AlertAction>
                <Button variant="outline" size="xs" onClick={() => setDemoPreview(false)}>
                  Exit sample
                </Button>
              </AlertAction>
            </Alert>
          )}

          {statusNotice && (
            <Alert role="status">
              <AlertDescription>{statusNotice}</AlertDescription>
              <AlertAction>
                <Button
                  variant="ghost"
                  size="icon-xs"
                  onClick={() => setStatusNotice(null)}
                  aria-label="Dismiss notification"
                >
                  <X aria-hidden="true" />
                </Button>
              </AlertAction>
            </Alert>
          )}

          {view === 'command' &&
            (activeAccount ? (
              <CommandCenterView
                account={activeAccount}
                news={effectiveNews}
                tickets={effectiveTickets}
                bridgeConnected={bridgeConnected}
                isPreview={isSampleMode}
                onNavigateSignals={() => setView('signals')}
              />
            ) : (
              <>
                <h1
                  id="main-heading"
                  tabIndex={-1}
                  className="text-xl font-semibold tracking-tight text-foreground"
                >
                  Overview
                </h1>
                {renderEmptyServerState}
              </>
            ))}

          {view === 'signals' && (
            <SignalDeskView
              tickets={effectiveTickets}
              onApproveManual={(ticket) => setPendingManualTicket(ticket)}
              onSkip={handleSkipTicket}
            />
          )}

          {view === 'accounts' &&
            (effectiveAccounts.length > 0 && activeAccount ? (
              <AccountsPayoutView
                accounts={effectiveAccounts}
                selectedAccountId={activeAccount.id}
                bridgeConnected={bridgeConnected}
                isPreview={isSampleMode}
                onSelectAccount={(id) => setSelectedAccountId(id)}
              />
            ) : (
              <>
                <h1
                  id="main-heading"
                  tabIndex={-1}
                  className="text-xl font-semibold tracking-tight text-foreground"
                >
                  Accounts
                </h1>
                {renderEmptyServerState}
              </>
            ))}

          {view === 'attribution' && <AttributionView rows={effectiveAttribution} />}

          {view === 'quant' && (
            <QuantLabView
              strategies={effectiveStrategies}
              liveOnline={isLive}
              liveRuns={liveRuns}
              onRunEvaluation={handleRunQuant}
            />
          )}

          {view === 'ops' && (
            <OpsBridgeView
              account={activeAccount}
              meta={effectiveOpsMeta}
              serverHealth={serverHealth}
              auditEvents={auditEvents}
              killSwitchActive={killSwitchActive}
              onClearKillSwitch={() => setClearKillSwitchOpen(true)}
              onConfirmNewsClear={handleConfirmNewsClear}
              onExportBrief={handleExportBrief}
            />
          )}
        </main>
      </div>

      {activeAccount && (
        <>
          <ConfirmDialog
            open={killSwitchOpen}
            title={`Halt new entries on ${activeAccount.name}?`}
            description="Blocks new orders across restarts. Existing Stop-Losses stay active."
            confirmLabel="Engage kill switch"
            destructive
            onConfirm={handleConfirmKillSwitch}
            onCancel={() => setKillSwitchOpen(false)}
          />

          <ConfirmDialog
            open={clearKillSwitchOpen}
            title={`Clear kill switch on ${activeAccount.name}?`}
            description="Re-enables new entries under all live compliance checks."
            confirmLabel="Clear kill switch"
            onConfirm={handleConfirmClearKillSwitch}
            onCancel={() => setClearKillSwitchOpen(false)}
          />
        </>
      )}

      <ConfirmDialog
        open={pendingManualTicket !== null}
        title={
          pendingManualTicket
            ? `Log manual ${pendingManualTicket.symbol}?`
            : 'Log manual trade?'
        }
        description={
          pendingManualTicket
            ? `${pendingManualTicket.direction} ${pendingManualTicket.finalLotSize} ${pendingManualTicket.assetClass === 'futures' ? 'ct' : 'lots'} · ${formatUsd(pendingManualTicket.actualRiskUsd)} risk.`
            : ''
        }
        confirmLabel="Log trade"
        onConfirm={handleConfirmManualTicket}
        onCancel={() => setPendingManualTicket(null)}
      />
    </div>
  );
}
