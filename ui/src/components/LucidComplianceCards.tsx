import { useEffect, useState } from 'react';
import { AlertOctagon, Clock, Lock, PauseCircle, ShieldCheck } from 'lucide-react';
import {
  formatCountdownSeconds,
  formatPctFromFraction,
  formatUsd,
  gaugeWidthPct,
} from '../lib/format';
import type { AccountSummary } from '../types/domain';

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
  const microscalpBarPct = Math.min(100, (microscalpShare / 0.5) * 100);
  const inactivityDays = account.daysUntilInactivityDeletion ?? null;

  const isEval = account.programType === 'futures_eval';
  const hasCycle = (account.cycleDaysTarget ?? 0) > 0;
  const isLocked = Boolean(account.mllLockedAtUsd);
  const flatTone = account.inForceFlatWindow
    ? 'border-[var(--halt-border)] bg-[var(--halt-bg)] text-[var(--halt-fg)]'
    : account.inEntryHaltWindow
      ? 'border-[var(--caution-border)] bg-[var(--caution-bg)] text-[var(--caution-fg)]'
      : 'border-[var(--border-hair)] bg-[var(--bg-surface)] text-[var(--ink-primary)]';

  return (
    <div className="space-y-4">
      {account.microscalpHaltLatched && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--halt-border)] bg-[var(--halt-bg)] px-4 py-3 text-sm text-[var(--halt-fg)]"
        >
          <div className="flex items-center gap-2 font-semibold">
            <AlertOctagon className="h-4 w-4 shrink-0" aria-hidden="true" />
            <span>
              Sticky &le;5s Microscalp Halt Latched (
              {formatPctFromFraction(account.microscalpProfitSharePct ?? '0', 1)} profit share)
            </span>
          </div>
          <span className="text-xs font-medium">
            New entries blocked — explicit human reset required after review.
          </span>
        </div>
      )}

      {account.softDllTripped && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--caution-border)] bg-[var(--caution-bg)] px-4 py-3 text-sm text-[var(--caution-fg)]"
        >
          <div className="flex items-center gap-2 font-semibold">
            <PauseCircle className="h-4 w-4 shrink-0" aria-hidden="true" />
            <span>Soft DLL Tripped — Entries Paused Until 18:00 ET Reopen</span>
          </div>
          <span className="text-xs font-medium">
            Account NOT breached while equity remains above {formatUsd(account.trailingFloor)} MLL.
          </span>
        </div>
      )}

      <section
        aria-label="Lucid futures compliance gauges"
        className="grid gap-3 md:grid-cols-2 xl:grid-cols-4"
      >
        {/* 1. EOD Trailing MLL */}
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
              EOD Trailing MLL
            </span>
            {isLocked ? (
              <span className="inline-flex items-center gap-1 rounded-full border border-[var(--safe-border)] bg-[var(--safe-bg)] px-2 py-0.5 text-[11px] font-semibold text-[var(--safe-fg)]">
                <Lock className="h-3 w-3" aria-hidden="true" />
                Locked {formatUsd(account.mllLockedAtUsd ?? '50100.00')}
              </span>
            ) : (
              <span className="rounded-full border border-[var(--border-hair)] bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-secondary)]">
                EOD 17:00 ET
              </span>
            )}
          </div>
          <div className="mt-2 font-num text-lg font-semibold text-[var(--ink-primary)]">
            {formatUsd(account.trailingFloor)}
          </div>
          <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className={`h-full rounded-full ${
                mllPct >= 75
                  ? 'bg-[var(--halt-fg)]'
                  : mllPct >= 50
                    ? 'bg-[var(--caution-fg)]'
                    : 'bg-[var(--accent-brand)]'
              }`}
              style={{ width: `${mllPct}%` }}
            />
          </div>
          <div className="mt-2 flex items-center justify-between text-xs text-[var(--ink-secondary)]">
            <span>
              Used {formatUsd(account.overallDdUsedUsd)} / {formatUsd(account.overallDdLimitUsd)}
            </span>
            <span className="font-num">HWM {formatUsd(account.eodBalanceHwm ?? account.highWaterMark)}</span>
          </div>
          {!isLocked && account.pendingLockAtUsd && (
            <p className="mt-1 text-[11px] text-[var(--ink-muted)]">
              Locks at {formatUsd(account.pendingLockAtUsd)} on 1st payout request.
            </p>
          )}
        </div>

        {/* 2. Soft DLL / LucidScale DLL */}
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
              {account.lucidScaleDllActive ? 'LucidScale DLL' : 'Soft DLL'}
            </span>
            {account.softDllTripped ? (
              <span className="inline-flex items-center gap-1 rounded-full border border-[var(--caution-border)] bg-[var(--caution-bg)] px-2 py-0.5 text-[11px] font-semibold text-[var(--caution-fg)]">
                Paused
              </span>
            ) : (
              <span className="inline-flex items-center gap-1 rounded-full border border-[var(--safe-border)] bg-[var(--safe-bg)] px-2 py-0.5 text-[11px] font-semibold text-[var(--safe-fg)]">
                <ShieldCheck className="h-3 w-3" aria-hidden="true" />
                Safe
              </span>
            )}
          </div>
          <div className="mt-2 font-num text-lg font-semibold text-[var(--ink-primary)]">
            {formatUsd(account.dailyLossUsedUsd)}{' '}
            <span className="text-xs font-normal text-[var(--ink-secondary)]">
              / {formatUsd(activeDll)}
            </span>
          </div>
          <div className="relative mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className={`h-full rounded-full ${
                account.softDllTripped
                  ? 'bg-[var(--halt-fg)]'
                  : dllPct >= 50
                    ? 'bg-[var(--caution-fg)]'
                    : 'bg-[var(--safe-fg)]'
              }`}
              style={{ width: `${dllPct}%` }}
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-[var(--caution-fg)]"
              style={{
                left: `${gaugeWidthPct(
                  String(Number(account.sodEquity) * Number(account.dailyLossEntryHaltPct)),
                  activeDll,
                )}%`,
              }}
              title={`Entry halt buffer (${formatPctFromFraction(account.dailyLossEntryHaltPct, 2)})`}
              aria-hidden="true"
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-[var(--halt-fg)]"
              style={{
                left: `${gaugeWidthPct(
                  String(Number(account.sodEquity) * Number(account.dailyLossFlattenPct)),
                  activeDll,
                )}%`,
              }}
              title={`Force flatten buffer (${formatPctFromFraction(account.dailyLossFlattenPct, 2)})`}
              aria-hidden="true"
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            {account.lucidScaleDllActive
              ? `Scaled above ${formatUsd(account.lucidScaleTriggerUsd ?? '52100.00')} (base ${formatUsd(account.lucidScaleBaseDllUsd ?? '1200.00')})`
              : 'Soft pause only — flattens & resets at 18:00 ET.'}
          </p>
        </div>

        {/* 3. Contract Scaling Gauge */}
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
              Scaling Tier
            </span>
            <span className="rounded border border-[var(--border-hair)] bg-[#fafbfc] px-1.5 py-0.5 font-num text-[11px] font-medium text-[var(--ink-secondary)]">
              20 / 30 / 40 μeq
            </span>
          </div>
          <div className="mt-2 font-num text-lg font-semibold text-[var(--ink-primary)]">
            {microUsed} / {microCap}{' '}
            <span className="text-xs font-normal text-[var(--ink-secondary)]">micros</span>
          </div>
          <div className="relative mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className="h-full rounded-full bg-[var(--accent-brand)]"
              style={{ width: `${microPct}%` }}
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-white/80"
              style={{ left: '50%' }}
              aria-hidden="true"
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-white/80"
              style={{ left: '75%' }}
              aria-hidden="true"
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            {account.scalingTierLabel ?? `Cap ${microCap} micros`} (1 mini = 10 micro)
          </p>
        </div>

        {/* 4. 16:45 ET Mandatory Flat Countdown */}
        <div className={`rounded-lg border p-4 ${flatTone}`}>
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1 text-xs font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
              <Clock className="h-3.5 w-3.5" aria-hidden="true" />
              16:45 ET Flat Cutoff
            </span>
            <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[11px] font-semibold text-[var(--ink-primary)]">
              {account.inForceFlatWindow
                ? 'FORCE FLAT'
                : account.inEntryHaltWindow
                  ? 'ENTRY HALT'
                  : 'OPEN'}
            </span>
          </div>
          <div className="mt-2 font-num text-lg font-semibold">
            {formatCountdownSeconds(countdown)}
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            Halt 16:30 ET · Force flat 16:40 ET · Reopen 18:00 ET (America/New_York)
          </p>
        </div>
      </section>

      <section
        aria-label="Lucid payout, microscalp, and inactivity monitors"
        className="grid gap-3 md:grid-cols-3"
      >
        {/* 5. Winning Days / Cycle Tracker */}
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
              {isEval
                ? 'Eval Profit Target'
                : hasCycle
                  ? '3-Day Payout Cycle'
                  : 'Winning Days Tracker'}
            </span>
            {account.evalPassed && (
              <span className="rounded-full border border-[var(--safe-border)] bg-[var(--safe-bg)] px-2 py-0.5 text-[11px] font-semibold text-[var(--safe-fg)]">
                Eval Passed
              </span>
            )}
          </div>

          {isEval ? (
            <>
              <div className="mt-2 font-num text-base font-semibold text-[var(--ink-primary)]">
                {formatUsd(account.totalProfitUsd, true)} /{' '}
                {formatUsd(account.profitTargetUsd ?? '3000.00')}
              </div>
              <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                <div
                  className="h-full rounded-full bg-[var(--safe-fg)]"
                  style={{
                    width: `${gaugeWidthPct(account.totalProfitUsd, account.profitTargetUsd ?? '3000.00')}%`,
                  }}
                />
              </div>
              <p className="mt-2 text-xs text-[var(--ink-secondary)]">
                {account.consistencyEnabled
                  ? `Consistency 40%: best day ${formatPctFromFraction(account.bestDaySharePct, 1)}`
                  : 'No consistency rule in Eval.'}
              </p>
            </>
          ) : hasCycle ? (
            <>
              <div className="mt-2 flex items-baseline justify-between font-num text-base font-semibold text-[var(--ink-primary)]">
                <span>
                  {account.cycleDaysElapsed ?? 0} / {account.cycleDaysTarget ?? 3} days
                </span>
                <span className="text-sm text-[var(--safe-fg)]">
                  {formatUsd(account.cycleProfitUsd ?? '0.00', true)} /{' '}
                  {formatUsd(account.cycleProfitTargetUsd ?? '500.00')}
                </span>
              </div>
              <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                <div
                  className="h-full rounded-full bg-[var(--safe-fg)]"
                  style={{
                    width: `${gaugeWidthPct(account.cycleProfitUsd ?? '0.00', account.cycleProfitTargetUsd ?? '500.00')}%`,
                  }}
                />
              </div>
              <p className="mt-2 text-xs text-[var(--ink-secondary)]">
                Buffer {formatUsd(account.payoutBufferUsd ?? '2100.00')}:{' '}
                <strong
                  className={
                    account.payoutBufferMet ? 'text-[var(--safe-fg)]' : 'text-[var(--caution-fg)]'
                  }
                >
                  {account.payoutBufferMet ? 'Met' : 'Not met'}
                </strong>{' '}
                · Withdrawable {formatUsd(account.withdrawablePayoutUsd ?? '0.00')}
              </p>
            </>
          ) : (
            <>
              <div className="mt-2 flex items-baseline justify-between font-num text-base font-semibold text-[var(--ink-primary)]">
                <span>
                  {account.qualifyingDays} / {account.requiredQualifyingDays} days &ge;{' '}
                  {formatUsd(account.minDayProfitUsd)}
                </span>
                <span className="text-xs font-normal text-[var(--ink-secondary)]">
                  Payout {account.payoutCount ?? 0}
                  {account.maxPayoutsToLive ? ` / ${account.maxPayoutsToLive}` : ''}
                </span>
              </div>
              <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                <div
                  className="h-full rounded-full bg-[var(--safe-fg)]"
                  style={{
                    width: `${Math.min(100, (account.qualifyingDays / Math.max(1, account.requiredQualifyingDays)) * 100)}%`,
                  }}
                />
              </div>
              <p className="mt-2 text-xs text-[var(--ink-secondary)]">
                No consistency rule · Withdrawable {formatUsd(account.withdrawablePayoutUsd ?? '0.00')} (50%)
              </p>
            </>
          )}
        </div>

        {/* 6. <=5s Microscalp Profit Share Meter */}
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
              &le;5s Microscalp Share
            </span>
            <span
              className={`rounded-full border px-2 py-0.5 text-[11px] font-semibold ${
                account.microscalpHaltLatched || microscalpShare >= 0.4
                  ? 'border-[var(--halt-border)] bg-[var(--halt-bg)] text-[var(--halt-fg)]'
                  : microscalpShare >= 0.25
                    ? 'border-[var(--caution-border)] bg-[var(--caution-bg)] text-[var(--caution-fg)]'
                    : 'border-[var(--safe-border)] bg-[var(--safe-bg)] text-[var(--safe-fg)]'
              }`}
            >
              {account.microscalpHaltLatched
                ? 'Halt Latched'
                : microscalpShare >= 0.25
                  ? 'Warning'
                  : 'Compliant'}
            </span>
          </div>
          <div className="mt-2 font-num text-base font-semibold text-[var(--ink-primary)]">
            {formatPctFromFraction(account.microscalpProfitSharePct ?? '0.0000', 1)}{' '}
            <span className="text-xs font-normal text-[var(--ink-secondary)]">/ 50% firm limit</span>
          </div>
          <div className="relative mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className={`h-full rounded-full ${
                account.microscalpHaltLatched || microscalpShare >= 0.4
                  ? 'bg-[var(--halt-fg)]'
                  : microscalpShare >= 0.25
                    ? 'bg-[var(--caution-fg)]'
                    : 'bg-[var(--safe-fg)]'
              }`}
              style={{ width: `${microscalpBarPct}%` }}
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-[var(--caution-fg)]"
              style={{ left: '50%' }}
              title="Warn at 25%"
              aria-hidden="true"
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-[var(--halt-fg)]"
              style={{ left: '80%' }}
              title="Sticky halt at 40%"
              aria-hidden="true"
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            Warn 25% · Sticky halt 40% · Min non-emergency exit hold 10s
          </p>
        </div>

        {/* 7. 30-Day Inactivity Counter */}
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
              30-Day Inactivity
            </span>
            <span
              className={`rounded-full border px-2 py-0.5 text-[11px] font-semibold ${
                inactivityDays !== null && inactivityDays <= 3
                  ? 'border-[var(--halt-border)] bg-[var(--halt-bg)] text-[var(--halt-fg)]'
                  : inactivityDays !== null && inactivityDays <= 7
                    ? 'border-[var(--caution-border)] bg-[var(--caution-bg)] text-[var(--caution-fg)]'
                    : 'border-[var(--safe-border)] bg-[var(--safe-bg)] text-[var(--safe-fg)]'
              }`}
            >
              {inactivityDays === null
                ? 'Active'
                : inactivityDays <= 7
                  ? 'Due Soon'
                  : 'OK'}
            </span>
          </div>
          <div className="mt-2 font-num text-base font-semibold text-[var(--ink-primary)]">
            {inactivityDays === null ? '—' : `${inactivityDays} days left`}
          </div>
          <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className={`h-full rounded-full ${
                inactivityDays !== null && inactivityDays <= 3
                  ? 'bg-[var(--halt-fg)]'
                  : inactivityDays !== null && inactivityDays <= 7
                    ? 'bg-[var(--caution-fg)]'
                    : 'bg-[var(--safe-fg)]'
              }`}
              style={{
                width: `${inactivityDays === null ? 0 : Math.min(100, (inactivityDays / 30) * 100)}%`,
              }}
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            &ge; $1.00 net PnL trade resets the 30-day deletion clock.
          </p>
        </div>
      </section>
    </div>
  );
}
