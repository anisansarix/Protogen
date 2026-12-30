import { Lock } from 'lucide-react';
import { formatPctFromFraction, formatUsd, isFuturesAccount } from '../lib/format';
import { BrokerBadge, PhaseBadge, StatusBadge } from '../components/StatusBadge';
import type { AccountSummary } from '../types/domain';

interface AccountsPayoutViewProps {
  accounts: AccountSummary[];
  selectedAccountId: string;
  bridgeConnected: boolean;
  isPreview: boolean;
  onSelectAccount: (id: string) => void;
}

export function AccountsPayoutView({
  accounts,
  selectedAccountId,
  bridgeConnected,
  isPreview,
  onSelectAccount,
}: AccountsPayoutViewProps) {
  return (
    <div className="space-y-5">
      <div>
        <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
          Accounts &amp; Payout Planner
        </h1>
        <p className="mt-1 text-sm text-[var(--ink-secondary)]">
          Multi-firm tracking across Lucid Trading (CME Futures EOD MLL, Soft DLL, winning days /
          3-day cycles) and FundingPips Zero (Spot FX consistency rules).
        </p>
      </div>

      <div className="grid gap-4 lg:grid-cols-2">
        {accounts.map((acc) => {
          const isFutures = isFuturesAccount(acc);
          const isSelected = acc.id === selectedAccountId;
          const totalProfit = Number(acc.totalProfitUsd);
          const bestDay = Number(acc.bestDayProfitUsd);
          const maxShare = Number(acc.maxDaySharePct);
          const reqTotal = maxShare > 0 ? bestDay / maxShare : 0;
          const extraNeeded = Math.max(0, reqTotal - totalProfit);
          const daysRemaining = Math.max(0, acc.requiredQualifyingDays - acc.qualifyingDays);
          const activeDll = acc.activeDailyLossLimitUsd ?? acc.dailyLossLimitUsd;

          return (
            <article
              key={acc.id}
              className={`rounded-lg border bg-[var(--bg-surface)] p-5 ${
                isSelected ? 'border-[var(--accent-brand)]' : 'border-[var(--border-hair)]'
              }`}
            >
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div>
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="text-base font-semibold text-[var(--ink-primary)]">{acc.name}</h2>
                    <PhaseBadge programType={acc.programType} />
                    <BrokerBadge
                      brokerKind={acc.brokerKind}
                      bridgeConnected={bridgeConnected}
                      isPreview={isPreview}
                    />
                  </div>
                  <p className="mt-0.5 text-xs text-[var(--ink-secondary)]">
                    {acc.firm} | {acc.mt5Server} |{' '}
                    {isFutures ? acc.accountLabel ?? acc.id : `Login ${acc.mt5Login}`}
                  </p>
                </div>
                <StatusBadge status={acc.status} />
              </div>

              {isFutures ? (
                <>
                  <dl className="mt-4 grid grid-cols-2 gap-3 text-sm sm:grid-cols-3">
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">Closed balance</dt>
                      <dd className="mt-0.5 font-num font-semibold text-[var(--ink-primary)]">
                        {formatUsd(acc.balance)}
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">EOD MLL Floor</dt>
                      <dd className="mt-0.5 flex items-center gap-1 font-num font-semibold text-[var(--ink-primary)]">
                        {acc.mllLockedAtUsd && (
                          <Lock className="h-3 w-3 text-[var(--safe-fg)]" aria-hidden="true" />
                        )}
                        {formatUsd(acc.trailingFloor)}
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">
                        {acc.lucidScaleDllActive ? 'LucidScale DLL' : 'Soft DLL'}
                      </dt>
                      <dd
                        className={`mt-0.5 font-num font-semibold ${
                          acc.softDllTripped ? 'text-[var(--caution-fg)]' : 'text-[var(--ink-primary)]'
                        }`}
                      >
                        {formatUsd(activeDll)} {acc.softDllTripped ? '(Paused)' : ''}
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">Scaling cap</dt>
                      <dd className="mt-0.5 font-num font-semibold text-[var(--ink-primary)]">
                        {acc.microEquivalentUsed ?? 0} / {acc.scalingCapMicros ?? 40} μeq
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">
                        {acc.programType === 'futures_eval'
                          ? 'Eval Target'
                          : (acc.cycleDaysTarget ?? 0) > 0
                            ? '3-Day Cycle'
                            : 'Winning Days'}
                      </dt>
                      <dd className="mt-0.5 font-num font-semibold text-[var(--ink-primary)]">
                        {acc.programType === 'futures_eval'
                          ? `${formatUsd(acc.totalProfitUsd)} / ${formatUsd(acc.profitTargetUsd ?? '3000.00')}`
                          : (acc.cycleDaysTarget ?? 0) > 0
                            ? `${acc.cycleDaysElapsed ?? 0}/${acc.cycleDaysTarget}d (${formatUsd(acc.cycleProfitUsd ?? '0.00')})`
                            : `${acc.qualifyingDays}/${acc.requiredQualifyingDays} >= ${formatUsd(acc.minDayProfitUsd)}`}
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">&le;5s / Inactivity</dt>
                      <dd
                        className={`mt-0.5 font-num font-semibold ${
                          acc.microscalpHaltLatched
                            ? 'text-[var(--halt-fg)]'
                            : 'text-[var(--ink-primary)]'
                        }`}
                      >
                        {formatPctFromFraction(acc.microscalpProfitSharePct ?? '0', 1)} ·{' '}
                        {acc.daysUntilInactivityDeletion ?? '—'}d
                      </dd>
                    </div>
                  </dl>

                  <p className="mt-4 rounded-md border border-[var(--border-hair)] bg-[#fafbfc] p-3 text-xs text-[var(--ink-secondary)]">
                    {acc.programType === 'futures_eval'
                      ? `Eval consistency: ${acc.consistencyEnabled ? `40% max day share (current ${formatPctFromFraction(acc.bestDaySharePct, 1)})` : 'None'}. Passing sets eval_passed and halts entries awaiting promotion.`
                      : (acc.cycleDaysTarget ?? 0) > 0
                        ? `Buffer ${formatUsd(acc.payoutBufferUsd ?? '2100.00')} (${acc.payoutBufferMet ? 'Met' : 'Not met'}). Cycle consistency ${formatPctFromFraction(acc.bestDaySharePct, 1)} | Lifetime ${formatPctFromFraction(acc.lifetimeBestDaySharePct ?? '0', 1)}. Withdrawable: ${formatUsd(acc.withdrawablePayoutUsd ?? '0.00')}.`
                        : `MLL lock: ${acc.mllLockedAtUsd ? `Locked at ${formatUsd(acc.mllLockedAtUsd)}` : `Pending ${formatUsd(acc.pendingLockAtUsd ?? '50100.00')} on 1st payout`}. Payout #${acc.payoutCount ?? 0}${acc.maxPayoutsToLive ? ` / ${acc.maxPayoutsToLive} to Live` : ''}. Withdrawable: ${formatUsd(acc.withdrawablePayoutUsd ?? '0.00')}.`}
                  </p>
                </>
              ) : (
                <>
                  <dl className="mt-4 grid grid-cols-2 gap-3 text-sm">
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">Total profit</dt>
                      <dd className="mt-0.5 font-num font-semibold text-[var(--ink-primary)]">
                        {formatUsd(acc.totalProfitUsd, true)}
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">Best day / share</dt>
                      <dd className="mt-0.5 font-num font-semibold text-[var(--ink-primary)]">
                        {formatUsd(acc.bestDayProfitUsd)} (
                        {formatPctFromFraction(acc.bestDaySharePct, 1)})
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">Trailing floor</dt>
                      <dd className="mt-0.5 font-num font-semibold text-[var(--ink-primary)]">
                        {formatUsd(acc.trailingFloor)} ({acc.trailingLocked ? 'Locked' : 'Active'})
                      </dd>
                    </div>
                    <div className="rounded-md bg-[#fafbfc] p-3">
                      <dt className="text-xs text-[var(--ink-secondary)]">Qualifying days</dt>
                      <dd className="mt-0.5 font-num font-semibold text-[var(--ink-primary)]">
                        {acc.qualifyingDays} / {acc.requiredQualifyingDays}
                      </dd>
                    </div>
                  </dl>

                  <p className="mt-4 rounded-md border border-[var(--border-hair)] bg-[#fafbfc] p-3 text-xs text-[var(--ink-secondary)]">
                    {extraNeeded > 0
                      ? `To keep best day at or below ${formatPctFromFraction(acc.maxDaySharePct, 0)}, earn +${formatUsd(extraNeeded.toFixed(2))} more profit across ${daysRemaining > 0 ? `${daysRemaining} more qualifying day(s)` : 'subsequent capped days'}.`
                      : 'Consistency share satisfied for current profit window.'}
                  </p>
                </>
              )}

              <div className="mt-4 flex justify-end">
                <button
                  type="button"
                  onClick={() => onSelectAccount(acc.id)}
                  className={`rounded-md px-3.5 py-1.5 text-sm font-medium ${
                    isSelected
                      ? 'bg-[var(--accent-brand-soft)] text-[var(--accent-brand)]'
                      : 'border border-[var(--border-hair)] text-[var(--ink-primary)] hover:bg-[var(--bg-subtle)]'
                  }`}
                >
                  {isSelected ? 'Selected' : 'Inspect account'}
                </button>
              </div>
            </article>
          );
        })}
      </div>
    </div>
  );
}
