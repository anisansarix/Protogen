export type Currency =
  | 'USD'
  | 'EUR'
  | 'GBP'
  | 'JPY'
  | 'AUD'
  | 'CAD'
  | 'CHF'
  | 'NZD'
  | 'XAU'
  | 'XAG';

export type ComplianceStatus =
  | 'safe'
  | 'caution_half_risk'
  | 'daily_profit_locked'
  | 'entry_halted'
  | 'emergency_flatten'
  | 'breached';

export type Direction = 'long' | 'short';

export type ExecutionMode = 'signal_only' | 'demo' | 'live';

export type ProgramType =
  | 'instant'
  | 'one_step'
  | 'two_step'
  | 'futures_eval'
  | 'futures_funded';

export type BrokerKind = 'mt5' | 'nt8' | 'sim';

export type DrawdownMode = 'intraday_trailing' | 'eod_trailing';

export type DailyLossKind = 'hard_breach' | 'soft_pause';

export type CorrelationGroup =
  | 'us_equity_index'
  | 'metals'
  | 'energy'
  | 'rates'
  | 'fx_g10'
  | 'crypto'
  | 'other';

export type ViewId =
  | 'command'
  | 'signals'
  | 'accounts'
  | 'attribution'
  | 'quant'
  | 'ops';

export interface CorrelationGroupExposure {
  group: CorrelationGroup;
  longRiskPct: string;
  shortRiskPct: string;
  totalRiskPct: string;
  microEquivalents: number;
  positionCount: number;
  openDirections: Direction[];
  symbols?: string[];
  blocked?: boolean;
  blockReason?: string | null;
  staleSiblingAlert?: string | null;
}

export interface AccountSummary {
  id: string;
  name: string;
  firm: string;
  programType: ProgramType;
  executionMode: ExecutionMode;
  mt5Login: number;
  mt5Server: string;
  resetTimezone: string;
  initialBalance: string;
  balance: string;
  equity: string;
  sodEquity: string;
  highWaterMark: string;
  trailingFloor: string;
  trailingLocked: boolean;
  dailyLossUsedUsd: string;
  dailyLossLimitUsd: string;
  dailyLossUsedPct: string;
  dailyLossEntryHaltPct: string;
  dailyLossFlattenPct: string;
  overallDdUsedUsd: string;
  overallDdLimitUsd: string;
  overallDdUsedPct: string;
  todayProfitUsd: string;
  dailyProfitCapUsd: string;
  dailyProfitLocked: boolean;
  totalProfitUsd: string;
  targetPayoutProfitUsd: string;
  bestDayProfitUsd: string;
  bestDaySharePct: string;
  maxDaySharePct: string;
  qualifyingDays: number;
  requiredQualifyingDays: number;
  minDayProfitUsd: string;
  status: ComplianceStatus;
  riskMultiplier: string;
  maxCurrencyExposurePct: string;
  maxTotalOpenRiskPct: string;
  maxOpenPositions: number;
  openPositionsCount: number;
  netExposureByCurrency: Record<Currency, string>;

  // Optional backward-compatible Lucid Futures / multi-firm fields (Wave 5A)
  brokerKind?: BrokerKind;
  drawdownMode?: DrawdownMode;
  dailyLossKind?: DailyLossKind;
  activeDailyLossLimitUsd?: string;
  softDllTripped?: boolean;
  eodBalanceHwm?: string;
  mllLockedAtUsd?: string | null;
  pendingLockAtUsd?: string | null;
  scalingCapMicros?: number | null;
  microEquivalentUsed?: number;
  scalingTierLabel?: string;
  inEntryHaltWindow?: boolean;
  inForceFlatWindow?: boolean;
  secondsUntilFlatCutoff?: number | null;
  consistencyEnabled?: boolean;
  lifetimeBestDaySharePct?: string;
  payoutBufferMet?: boolean;
  payoutBufferUsd?: string | null;
  withdrawablePayoutUsd?: string;
  payoutCount?: number;
  maxPayoutsToLive?: number | null;
  evalPassed?: boolean;
  profitTargetUsd?: string | null;
  cycleDaysElapsed?: number;
  cycleDaysTarget?: number | null;
  cycleProfitUsd?: string;
  cycleProfitTargetUsd?: string | null;
  lucidScaleDllActive?: boolean;
  lucidScaleBaseDllUsd?: string;
  lucidScaleTriggerUsd?: string;
  microscalpProfitSharePct?: string;
  microscalpHaltLatched?: boolean;
  daysUntilInactivityDeletion?: number | null;
  newsBlackoutEnabled?: boolean;
  maxGroupRiskPct?: string;
  correlationGroup?: CorrelationGroup;
  correlationExposureByGroup?: Partial<Record<CorrelationGroup, CorrelationGroupExposure>>;
  antiHedgingBlockedGroups?: CorrelationGroup[];
  antiHedgingNotes?: string[];
  accountLabel?: string;
}

export interface SignalTicketItem {
  id: string;
  accountId: string;
  strategyId: string;
  symbol: string;
  baseCurrency: Currency;
  quoteCurrency: Currency;
  direction: Direction;
  magicNumber: string;
  entryPrice: string;
  stopLoss: string;
  takeProfit: string;
  rewardToRisk: string;
  finalLotSize: string;
  lossPerLotUsd: string;
  actualRiskUsd: string;
  actualRiskPct: string;
  usdExposureDeltaPct: string;
  consistencyImpactNote: string;
  newsStatus: 'clear' | 'blocked';
  newsNote: string;
  skipReason: string | null;
  status: 'pending' | 'approved_manual' | 'sent_demo' | 'skipped';
  assetClass?: 'fx' | 'futures';
  correlationGroup?: CorrelationGroup;
  estimatedRtFeesUsd?: string;
}

export interface NewsBlackoutItem {
  id: string;
  title: string;
  currency: Currency;
  impact: 'high' | 'medium';
  eventTimeUtc: string;
  windowLabel: string;
  affectedPairs: string[];
  activeNow: boolean;
}

export interface AttributionRow {
  id: string;
  group: string;
  bucket: 'pair' | 'session' | 'strategy' | 'currency';
  trades: number;
  winRatePct: string;
  profitFactor: string;
  expectancyR: string;
  netPnlUsd: string;
  avgSlippagePips: string;
}

export interface StrategyValidationRow {
  id: string;
  name: string;
  pairs: string;
  inSamplePf: string;
  oosTrades: number;
  oosPf: string;
  stressPf15x: string;
  maxTrailingDdPct: string;
  survivalProbPct: string;
  gateStatus: 'demo_approved' | 'research' | 'rejected';
}

export interface DailyBriefMeta {
  generatedAtUtc: string;
  bridgeStatus: 'online_demo' | 'disconnected' | 'sample_preview';
  heartbeatAgeSec: number;
  newsCalendarStatus: 'fresh' | 'stale';
  dbStatus: 'healthy_wal';
  snapshotFiles: string[];
}
