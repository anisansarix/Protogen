import type { ComplianceStatus } from '../types/domain';
import { statusLabel, statusTone } from '../lib/format';

interface StatusBadgeProps {
  status: ComplianceStatus;
}

export function StatusBadge({ status }: StatusBadgeProps) {
  const tone = statusTone(status);
  const label = statusLabel(status);

  const styles: Record<typeof tone, string> = {
    safe: 'bg-[var(--safe-bg)] text-[var(--safe-fg)] border-[var(--safe-border)]',
    caution: 'bg-[var(--caution-bg)] text-[var(--caution-fg)] border-[var(--caution-border)]',
    locked: 'bg-[var(--locked-bg)] text-[var(--locked-fg)] border-[var(--locked-border)]',
    halt: 'bg-[var(--halt-bg)] text-[var(--halt-fg)] border-[var(--halt-border)]',
  };

  const dotColors: Record<typeof tone, string> = {
    safe: 'bg-[var(--safe-fg)]',
    caution: 'bg-[var(--caution-fg)]',
    locked: 'bg-[var(--locked-fg)]',
    halt: 'bg-[var(--halt-fg)]',
  };

  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-semibold ${styles[tone]}`}
    >
      <span className={`h-1.5 w-1.5 rounded-full ${dotColors[tone]}`} aria-hidden="true" />
      {label}
    </span>
  );
}
