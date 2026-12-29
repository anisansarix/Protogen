import type { ComplianceStatus } from '../types/domain';

const METALS = new Set(['XAUUSD', 'XAGUSD']);

/** Exact instrument decimal places per ProtoGen Operating Center rules. */
export function instrumentDecimals(symbol: string): number {
  const upper = symbol.toUpperCase();
  if (METALS.has(upper)) {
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

/** Converts a fraction string like `"0.0025"` into `"0.25%"`. */
export function formatPctFromFraction(raw: string, decimals = 2, showSign = false): string {
  const num = Number(raw);
  if (!Number.isFinite(num)) {
    return raw;
  }
  const pct = num * 100;
  const formatted = pct.toFixed(decimals);
  if (showSign && pct > 0) {
    return `+${formatted}%`;
  }
  return `${formatted}%`;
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
