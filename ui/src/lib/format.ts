import type {
  AccountSummary,
  BrokerKind,
  ComplianceStatus,
  CorrelationGroup,
  ProgramType,
} from '../types/domain';

const METALS_FX = new Set(['XAUUSD', 'XAGUSD']);
const FUTURES_TWO_DP_PREFIXES = ['MES', 'MNQ', 'ES', 'NQ'];
const FUTURES_ONE_DP_PREFIXES = ['MGC', 'GC'];

/** Exact instrument decimal places per ProtoGen Operating Center rules. */
export function instrumentDecimals(symbol: string): number {
  const upper = symbol.toUpperCase();
  if (METALS_FX.has(upper)) {
    return 2;
  }
  if (FUTURES_ONE_DP_PREFIXES.some((prefix) => upper === prefix || upper.startsWith(prefix))) {
    return 1;
  }
  if (FUTURES_TWO_DP_PREFIXES.some((prefix) => upper === prefix || upper.startsWith(prefix))) {
    return 2;
  }
  if (upper.includes('JPY')) {
    return 3;
  }
  return 5;
}

/**
 * Formats an exact decimal string to fixed fraction digits without converting
 * through binary floating point arithmetic.
 */
export function formatDecimalExact(raw: string, decimals: number): string {
  const trimmed = raw.trim();
  if (!/^-?\d+(\.\d+)?$/.test(trimmed)) {
    return raw;
  }
  const negative = trimmed.startsWith('-');
  const unsigned = negative ? trimmed.slice(1) : trimmed;
  const [intPart = '0', fracPart = ''] = unsigned.split('.');

  if (decimals <= 0) {
    return `${negative ? '-' : ''}${intPart}`;
  }

  let nextFrac = fracPart;
  if (nextFrac.length < decimals) {
    nextFrac = nextFrac.padEnd(decimals, '0');
  } else if (nextFrac.length > decimals) {
    nextFrac = nextFrac.slice(0, decimals);
  }
  const sign = negative && (intPart !== '0' || /[1-9]/.test(nextFrac)) ? '-' : '';
  return `${sign}${intPart}.${nextFrac}`;
}

export function formatPrice(symbol: string, raw: string): string {
  return formatDecimalExact(raw, instrumentDecimals(symbol));
}

export function formatLots(raw: string): string {
  return formatDecimalExact(raw, 2);
}

export function formatContracts(raw: string): string {
  return formatDecimalExact(raw, 0);
}

export function formatUsd(raw: string, showSign = false): string {
  const fixed = formatDecimalExact(raw, 2);
  const negative = fixed.startsWith('-');
  const unsigned = negative ? fixed.slice(1) : fixed;
  const [intPart = '0', fracPart = '00'] = unsigned.split('.');
  const withCommas = intPart.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  if (negative) {
    return `-$${withCommas}.${fracPart}`;
  }
  if (showSign && (intPart !== '0' || fracPart !== '00')) {
    return `+$${withCommas}.${fracPart}`;
  }
  return `$${withCommas}.${fracPart}`;
}

/**
 * Converts a fraction string like `"0.0025"` into `"0.25%"` using exact string shifting
 * (avoids IEEE-754 multiplication drift such as `0.29 * 100 === 28.999999999999996`).
 */
export function formatPctFromFraction(raw: string, decimals = 2, showSign = false): string {
  const trimmed = raw.trim();
  if (!/^-?\d+(\.\d+)?$/.test(trimmed)) {
    return raw;
  }
  const negative = trimmed.startsWith('-');
  const unsigned = negative ? trimmed.slice(1) : trimmed;
  const [intRaw = '0', fracRaw = ''] = unsigned.split('.');
  const padded = fracRaw.padEnd(2, '0');
  const shiftedInt = (intRaw + padded.slice(0, 2)).replace(/^0+(?=\d)/, '') || '0';
  const shiftedFrac = padded.slice(2);
  const shifted = shiftedFrac.length > 0 ? `${shiftedInt}.${shiftedFrac}` : shiftedInt;
  const fixed = formatDecimalExact(negative ? `-${shifted}` : shifted, decimals);
  const isZero = /^-?0(\.0+)?$/.test(fixed);
  if (isZero) {
    return decimals > 0 ? `0.${'0'.repeat(decimals)}%` : '0%';
  }
  if (showSign && !fixed.startsWith('-')) {
    return `+${fixed}%`;
  }
  return `${fixed}%`;
}

export function formatCountdownSeconds(totalSeconds: number | null | undefined): string {
  if (totalSeconds === null || totalSeconds === undefined || !Number.isFinite(totalSeconds)) {
    return '--:--:--';
  }
  const clamped = Math.max(0, Math.floor(totalSeconds));
  const hrs = Math.floor(clamped / 3600);
  const mins = Math.floor((clamped % 3600) / 60);
  const secs = clamped % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${pad(hrs)}:${pad(mins)}:${pad(secs)}`;
}

export function isFuturesAccount(account: Pick<AccountSummary, 'programType'>): boolean {
  return account.programType === 'futures_eval' || account.programType === 'futures_funded';
}

export function accountPhaseLabel(programType: ProgramType): string {
  switch (programType) {
    case 'futures_eval':
      return 'Eval';
    case 'futures_funded':
      return 'Funded';
    case 'instant':
      return 'Instant';
    case 'one_step':
      return '1-Step';
    case 'two_step':
      return '2-Step';
  }
}

export function resolveBrokerBadge(
  brokerKind: BrokerKind | undefined,
  bridgeConnected: boolean,
  isPreview: boolean,
  executionMode?: AccountSummary['executionMode'],
): { label: string; tone: 'safe' | 'caution' | 'locked' | 'halt' } {
  if (!isPreview && !bridgeConnected) {
    return { label: 'DISCONNECTED', tone: 'halt' };
  }
  const isLive = executionMode === 'live';
  if (brokerKind === 'nt8') {
    return {
      label: isLive ? 'NT8 LIVE' : 'NT8 SIM',
      tone: isLive ? 'halt' : isPreview ? 'caution' : 'safe',
    };
  }
  if (brokerKind === 'sim') {
    return { label: 'SIM REPLAY', tone: 'locked' };
  }
  return {
    label: isLive ? 'MT5 LIVE' : 'MT5 DEMO',
    tone: isLive ? 'halt' : isPreview ? 'caution' : 'safe',
  };
}

export function correlationGroupLabel(group: CorrelationGroup): string {
  switch (group) {
    case 'us_equity_index':
      return 'US Equity Index';
    case 'metals':
      return 'Metals';
    case 'energy':
      return 'Energy';
    case 'rates':
      return 'Rates';
    case 'fx_g10':
      return 'FX G10';
    case 'crypto':
      return 'Crypto';
    case 'other':
      return 'Other';
  }
}

export function statusLabel(status: ComplianceStatus): string {
  switch (status) {
    case 'safe':
      return 'Safe';
    case 'caution_half_risk':
      return 'Caution (0.5x risk)';
    case 'daily_profit_locked':
      return 'Profit locked';
    case 'entry_halted':
      return 'Entry halted';
    case 'emergency_flatten':
      return 'Emergency flatten';
    case 'breached':
      return 'Breached';
  }
}

export function statusTone(status: ComplianceStatus): 'safe' | 'caution' | 'locked' | 'halt' {
  switch (status) {
    case 'safe':
      return 'safe';
    case 'caution_half_risk':
      return 'caution';
    case 'daily_profit_locked':
      return 'locked';
    case 'entry_halted':
    case 'emergency_flatten':
    case 'breached':
      return 'halt';
  }
}

/** Clamps a numeric fraction ratio strictly into [0, 100] for visual gauges. */
export function gaugeWidthPct(usedRaw: string, limitRaw: string): number {
  const used = Number(usedRaw);
  const limit = Number(limitRaw);
  if (!Number.isFinite(used) || !Number.isFinite(limit) || limit <= 0) {
    return 0;
  }
  return Math.max(0, Math.min(100, (used / limit) * 100));
}
