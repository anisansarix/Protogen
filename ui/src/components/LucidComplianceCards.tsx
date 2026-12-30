import { useEffect, useState } from 'react';
import { AlertOctagon, ChevronDown, Clock, Lock, PauseCircle } from 'lucide-react';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { MeterBar } from '@/components/MeterBar';
import { SemanticBadge } from '@/components/StatusBadge';
import {
  formatCountdownSeconds,
  formatPctFromFraction,
  formatUsd,
  gaugeWidthPct,
} from '@/lib/format';
import type { AccountSummary } from '@/types/domain';

interface LucidComplianceCardsProps {
  account: AccountSummary;
}

export function LucidComplianceCards({ account }: LucidComplianceCardsProps) {
  const [countdown, setCountdown] = useState<number | null>(
    account.secondsUntilFlatCutoff ?? null,
  );

  useEffect(() => {
    setCountdown(account.secondsUntilFlatCutoff ?? null);
  }, [account.id, account.secondsUntilFlatCutoff]);

  const hasCountdown = countdown !== null;

  useEffect(() => {
    if (!hasCountdown) {
      return;
    }
    const timer = window.setInterval(() => {
      setCountdown((prev) => (prev === null ? null : Math.max(0, prev - 1)));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [hasCountdown]);

  const activeDll = account.activeDailyLossLimitUsd ?? account.dailyLossLimitUsd;
  const dllPct = gaugeWidthPct(account.dailyLossUsedUsd, activeDll);
  const mllPct = gaugeWidthPct(account.overallDdUsedUsd, account.overallDdLimitUsd);
  const microCap = account.scalingCapMicros ?? 40;
  const microUsed = account.microEquivalentUsed ?? 0;
  const microPct = microCap > 0 ? Math.min(100, (microUsed / microCap) * 100) : 0;
  const microscalpShare = Number(account.microscalpProfitSharePct ?? '0');
  const inactivityDays = account.daysUntilInactivityDeletion ?? null;

  const isEval = account.programType === 'futures_eval';
  const hasCycle = (account.cycleDaysTarget ?? 0) > 0;
  const isLocked = Boolean(account.mllLockedAtUsd);

  return (
    <div className="flex flex-col gap-3">
      {account.microscalpHaltLatched && (
        <Alert
          variant="destructive"
          className="border-destructive-border bg-destructive-surface"
        >
          <AlertOctagon aria-hidden="true" />
          <AlertTitle>
            Microscalp halt latched ({formatPctFromFraction(account.microscalpProfitSharePct ?? '0', 1)})
          </AlertTitle>
          <AlertDescription>Operator reset required before new entries.</AlertDescription>
        </Alert>
      )}

      {account.softDllTripped && (
        <Alert className="border-caution-border bg-caution-surface text-caution">
          <PauseCircle aria-hidden="true" />
          <AlertTitle>Soft DLL paused until 18:00 ET</AlertTitle>
          <AlertDescription className="text-caution/90">
            Floor {formatUsd(account.trailingFloor)} intact.
          </AlertDescription>
        </Alert>
      )}

      {/* Calm 4-up metric strip — label, primary number, meter only */}
      <section
        aria-label="Lucid futures compliance gauges"
        className="grid gap-px overflow-hidden rounded-lg border bg-border md:grid-cols-2 xl:grid-cols-4"
      >
        <div className="flex flex-col gap-2 bg-card p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">MLL floor</span>
            {isLocked ? (
              <SemanticBadge tone="safe">
                <Lock aria-hidden="true" />
                Locked
              </SemanticBadge>
            ) : (
              <span className="text-[11px] text-muted-foreground">EOD</span>
            )}
          </div>
          <div className="font-num text-xl font-semibold tracking-tight text-foreground">
            {formatUsd(account.trailingFloor)}
          </div>
          <MeterBar
            valuePct={mllPct}
            tone={mllPct >= 75 ? 'halt' : mllPct >= 50 ? 'caution' : 'chart'}
            label="EOD trailing MLL usage"
          />
          <span className="font-num text-[11px] text-muted-foreground">
            {formatUsd(account.overallDdUsedUsd)} / {formatUsd(account.overallDdLimitUsd)} used
          </span>
        </div>

        <div className="flex flex-col gap-2 bg-card p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">
              {account.lucidScaleDllActive ? 'Scaled DLL' : 'Soft DLL'}
            </span>
            <SemanticBadge tone={account.softDllTripped ? 'caution' : 'safe'}>
              {account.softDllTripped ? 'Paused' : 'Safe'}
            </SemanticBadge>
          </div>
          <div className="flex items-baseline gap-1.5 font-num">
            <span className="text-xl font-semibold tracking-tight text-foreground">
              {formatUsd(account.dailyLossUsedUsd)}
            </span>
            <span className="text-xs text-muted-foreground">/ {formatUsd(activeDll)}</span>
          </div>
          <MeterBar
            valuePct={dllPct}
            tone={account.softDllTripped ? 'halt' : dllPct >= 50 ? 'caution' : 'safe'}
            label="Daily loss limit usage"
          />
        </div>

        <div className="flex flex-col gap-2 bg-card p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">Scaling cap</span>
            <span className="font-num text-[11px] text-muted-foreground">μeq</span>
          </div>
          <div className="flex items-baseline gap-1.5 font-num">
            <span className="text-xl font-semibold tracking-tight text-foreground">
              {microUsed}
            </span>
            <span className="text-xs text-muted-foreground">/ {microCap} micros</span>
          </div>
          <MeterBar valuePct={microPct} tone="primary" label="Scaling tier contract capacity" />
        </div>

        <div
          className={
            account.inForceFlatWindow
              ? 'flex flex-col gap-2 bg-destructive-surface p-4'
              : account.inEntryHaltWindow
                ? 'flex flex-col gap-2 bg-caution-surface p-4'
                : 'flex flex-col gap-2 bg-card p-4'
          }
        >
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
              <Clock className="size-3.5" aria-hidden="true" />
              Flat cutoff
            </span>
            <SemanticBadge
              tone={
                account.inForceFlatWindow
                  ? 'halt'
                  : account.inEntryHaltWindow
                    ? 'caution'
                    : 'safe'
              }
            >
              {account.inForceFlatWindow
                ? 'Flat'
                : account.inEntryHaltWindow
                  ? 'Halted'
                  : 'Open'}
            </SemanticBadge>
          </div>
          <div className="font-num text-xl font-semibold tracking-tight text-foreground">
            {formatCountdownSeconds(countdown)}
          </div>
          <span className="font-num text-[11px] text-muted-foreground">16:45 ET</span>
        </div>
      </section>

      {/* Progressive disclosure for secondary firm rule limits */}
      <details className="group rounded-lg border bg-card">
        <summary className="flex cursor-pointer list-none items-center justify-between px-4 py-2.5 text-xs font-medium text-muted-foreground hover:text-foreground">
          <span>
            {isEval ? 'Eval target' : hasCycle ? 'Cycle progress' : 'Winning days'} · Microscalp{' '}
            {formatPctFromFraction(account.microscalpProfitSharePct ?? '0.0000', 1)} · Inactivity{' '}
            {inactivityDays === null ? '—' : `${inactivityDays}d`}
          </span>
          <ChevronDown
            className="size-3.5 transition-transform group-open:rotate-180"
            aria-hidden="true"
          />
        </summary>
        <div className="grid gap-3 border-t p-4 text-xs sm:grid-cols-3">
          <div className="flex flex-col gap-1">
            <span className="text-muted-foreground">
              {isEval ? 'Profit target' : hasCycle ? '3-day cycle' : 'Winning days'}
            </span>
            <span className="font-num font-semibold text-foreground">
              {isEval
                ? `${formatUsd(account.totalProfitUsd, true)} / ${formatUsd(account.profitTargetUsd ?? '3000.00')}`
                : hasCycle
                  ? `${account.cycleDaysElapsed ?? 0}/${account.cycleDaysTarget}d · ${formatUsd(account.cycleProfitUsd ?? '0.00', true)}`
                  : `${account.qualifyingDays}/${account.requiredQualifyingDays} days`}
            </span>
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-muted-foreground">&le;5s microscalp share</span>
            <span
              className={
                account.microscalpHaltLatched || microscalpShare >= 0.4
                  ? 'font-num font-semibold text-destructive'
                  : 'font-num font-semibold text-foreground'
              }
            >
              {formatPctFromFraction(account.microscalpProfitSharePct ?? '0.0000', 1)} / 50%
            </span>
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-muted-foreground">Inactivity clock</span>
            <span className="font-num font-semibold text-foreground">
              {inactivityDays === null ? 'Active' : `${inactivityDays} days left`}
            </span>
          </div>
        </div>
      </details>
    </div>
  );
}
