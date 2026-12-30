import { cn } from 'cn';
import { Badge } from '@/components/ui/badge';
import {
  accountPhaseLabel,
  resolveBrokerBadge,
  statusLabel,
  statusTone,
} from '@/lib/format';
import type { AccountSummary, BrokerKind, ComplianceStatus, ProgramType } from '@/types/domain';

export type SemanticTone = 'safe' | 'caution' | 'locked' | 'halt';

const TONE_BADGE_CLASS: Record<SemanticTone, string> = {
  safe: 'border-safe-border bg-safe-surface text-safe',
  caution: 'border-caution-border bg-caution-surface text-caution',
  locked: 'border-locked-border bg-locked-surface text-locked',
  halt: 'border-destructive-border bg-destructive-surface text-destructive',
};

const TONE_DOT_CLASS: Record<SemanticTone, string> = {
  safe: 'bg-safe',
  caution: 'bg-caution',
  locked: 'bg-locked',
  halt: 'bg-destructive',
};

export function SemanticBadge({
  tone,
  children,
  dot = false,
  className,
}: {
  tone: SemanticTone;
  children: React.ReactNode;
  dot?: boolean;
  className?: string;
}) {
  return (
    <Badge
      variant="outline"
      className={cn(TONE_BADGE_CLASS[tone], 'font-medium', className)}
    >
      {dot && (
        <span
          className={cn('size-1.5 shrink-0 rounded-full', TONE_DOT_CLASS[tone])}
          aria-hidden="true"
        />
      )}
      {children}
    </Badge>
  );
}

export function StatusBadge({ status }: { status: ComplianceStatus }) {
  return (
    <SemanticBadge tone={statusTone(status)} dot>
      {statusLabel(status)}
    </SemanticBadge>
  );
}

export function PhaseBadge({ programType }: { programType: ProgramType }) {
  const tone: SemanticTone =
    programType === 'futures_eval'
      ? 'locked'
      : programType === 'futures_funded'
        ? 'safe'
        : 'caution';
  return (
    <SemanticBadge tone={tone}>{accountPhaseLabel(programType)}</SemanticBadge>
  );
}

export function BrokerBadge({
  brokerKind,
  bridgeConnected,
  isPreview,
  executionMode,
}: {
  brokerKind: BrokerKind | undefined;
  bridgeConnected: boolean;
  isPreview: boolean;
  executionMode?: AccountSummary['executionMode'];
}) {
  const { label, tone } = resolveBrokerBadge(
    brokerKind,
    bridgeConnected,
    isPreview,
    executionMode,
  );
  return (
    <SemanticBadge tone={tone} dot className="font-num">
      {label}
    </SemanticBadge>
  );
}
