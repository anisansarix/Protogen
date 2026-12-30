import { cn } from 'cn';

export interface MeterMarker {
  pct: number;
  tone: 'caution' | 'halt' | 'neutral';
  title: string;
}

const FILL_TONE_CLASS = {
  primary: 'bg-primary',
  safe: 'bg-safe',
  caution: 'bg-caution',
  locked: 'bg-locked',
  halt: 'bg-destructive',
  chart: 'bg-chart-2',
  transparent: 'bg-transparent',
} as const;

const MARKER_TONE_CLASS = {
  caution: 'bg-caution',
  halt: 'bg-destructive',
  neutral: 'bg-foreground/35',
} as const;

interface MeterBarProps {
  valuePct: number;
  tone?: keyof typeof FILL_TONE_CLASS;
  markers?: MeterMarker[];
  label: string;
  size?: 'sm' | 'md';
  className?: string;
}

export function MeterBar({
  valuePct,
  tone = 'safe',
  markers = [],
  label,
  size = 'md',
  className,
}: MeterBarProps) {
  const clamped = Number.isFinite(valuePct) ? Math.max(0, Math.min(100, valuePct)) : 0;

  return (
    <div
      role="meter"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(clamped)}
      className={cn(
        'relative w-full overflow-hidden rounded-full bg-muted',
        size === 'sm' ? 'h-1.5' : 'h-2',
        className,
      )}
    >
      <div
        className={cn('h-full rounded-full transition-[width] duration-200', FILL_TONE_CLASS[tone])}
        style={{ width: `${clamped}%` }}
      />
      {markers.map((marker) => (
        <span
          key={`${marker.title}-${marker.pct}`}
          className={cn('absolute inset-y-0 w-0.5', MARKER_TONE_CLASS[marker.tone])}
          style={{ left: `${Math.max(0, Math.min(100, marker.pct))}%` }}
          title={marker.title}
          aria-hidden="true"
        />
      ))}
    </div>
  );
}
