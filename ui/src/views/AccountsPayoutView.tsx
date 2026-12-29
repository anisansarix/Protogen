import { formatPctFromFraction, formatUsd } from '../lib/format';
import { StatusBadge } from '../components/StatusBadge';
import type { AccountSummary } from '../types/domain';

interface AccountsPayoutViewProps {
  accounts: AccountSummary[];
  selectedAccountId: string;
  onSelectAccount: (id: string) => void;
}

export function AccountsPayoutView({
  accounts,
  selectedAccountId,
  onSelectAccount,
}: AccountsPayoutViewProps) {
  return (
    <div className="space-y-5">
      <div>
        <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
          Accounts &amp; Payout Planner
        </h1>
        <p className="mt-1 text-sm text-[var(--ink-secondary)]">
          Track consistency denominator requirements, Daily Profit Lock caps, and qualifying day
          targets across prop accounts.
        </p>
      </div>

      <div className="grid gap-4 lg:grid-cols-2">
        {accounts.map((acc) => {
          const totalProfit = Number(acc.totalProfitUsd);
          const bestDay = Number(acc.bestDayProfitUsd);
          const maxShare = Number(acc.maxDaySharePct);
          const reqTotal = maxShare > 0 ? bestDay / maxShare : 0;
          const extraNeeded = Math.max(0, reqTotal - totalProfit);
          const daysRemaining = Math.max(0, acc.requiredQualifyingDays - acc.qualifyingDays);
          const isSelected = acc.id === selectedAccountId;

          return (
            <article
              key={acc.id}
              className={`rounded-lg border bg-[var(--bg-surface)] p-5 ${
                isSelected ? 'border-[var(--accent-brand)]' : 'border-[var(--border-hair)]'
              }`}
            >
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div>
                  <h2 className="text-base font-semibold text-[var(--ink-primary)]">{acc.name}</h2>
                  <p className="text-xs text-[var(--ink-secondary)]">
                    {acc.firm} | {acc.executionMode === 'demo' ? 'MT5 Demo' : 'Signal-Only'} | Login{' '}
                    {acc.mt5Login}
                  </p>
                </div>
                <StatusBadge status={acc.status} />
              </div>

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
                    {formatUsd(acc.bestDayProfitUsd)} ({formatPctFromFraction(acc.bestDaySharePct, 1)})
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
