import type { BrokerKind, ComplianceStatus, ProgramType } from '../types/domain';
import {
  accountPhaseLabel,
  resolveBrokerBadge,
  statusLabel,
  statusTone,
} from '../lib/format';

const TONE_STYLES: Record<'safe' | 'caution' | 'locked' | 'halt', string> = {
  safe: 'bg-[var(--safe-bg)] text-[var(--safe-fg)] border-[var(--safe-border)]',
  caution: 'bg-[var(--caution-bg)] text-[var(--caution-fg)] border-[var(--caution-border)]',
  locked: 'bg-[var(--locked-bg)] text-[var(--locked-fg)] border-[var(--locked-border)]',
  halt: 'bg-[var(--halt-bg)] text-[var(--halt-fg)] border-[var(--halt-border)]',
};

const DOT_STYLES: Record<'safe' | 'caution' | 'locked' | 'halt', string> = {
  safe: 'bg-[var(--safe-fg)]',
  caution: 'bg-[var(--caution-fg)]',
  locked: 'bg-[var(--locked-fg)]',
  halt: 'bg-[var(--halt-fg)]',
};

interface StatusBadgeProps {
  status: ComplianceStatus;
}

export function StatusBadge({ status }: StatusBadgeProps) {
  const tone = statusTone(status);
  const label = statusLabel(status);

  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-semibold ${TONE_STYLES[tone]}`}
    >
      <span className={`h-1.5 w-1.5 rounded-full ${DOT_STYLES[tone]}`} aria-hidden="true" />
      {label}
    </span>
  );
}

interface PhaseBadgeProps {
  programType: ProgramType;
}

export function PhaseBadge({ programType }: PhaseBadgeProps) {
  const label = accountPhaseLabel(programType);
  const tone =
    programType === 'futures_eval'
      ? 'locked'
      : programType === 'futures_funded'
        ? 'safe'
        : 'caution';
  return (
    <span
      className={`inline-flex items-center rounded border px-1.5 py-0.5 text-[11px] font-semibold uppercase tracking-wide ${TONE_STYLES[tone]}`}
    >
      {label}
    </span>
  );
}

interface BrokerBadgeProps {
  brokerKind: BrokerKind | undefined;
  bridgeConnected: boolean;
  isPreview: boolean;
}

export function BrokerBadge({ brokerKind, bridgeConnected, isPreview }: BrokerBadgeProps) {
  const { label, tone } = resolveBrokerBadge(brokerKind, bridgeConnected, isPreview);
  return (
    <span
      className={`inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-num text-[11px] font-semibold tracking-wide ${TONE_STYLES[tone]}`}
    >
      <span className={`h-1.5 w-1.5 rounded-full ${DOT_STYLES[tone]}`} aria-hidden="true" />
      {label}
    </span>
  );
}
