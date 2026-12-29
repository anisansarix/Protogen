import { formatPctFromFraction, formatUsd, gaugeWidthPct } from '../lib/format';
import type { AccountSummary } from '../types/domain';
import { ExposureMatrix } from '../components/ExposureMatrix';
import { StatusBadge } from '../components/StatusBadge';
import type { NewsBlackoutItem, SignalTicketItem } from '../types/domain';

interface CommandCenterViewProps {
  account: AccountSummary;
  news: NewsBlackoutItem[];
  tickets: SignalTicketItem[];
  onNavigateSignals: () => void;
}

export function CommandCenterView({
  account,
  news,
  tickets,
  onNavigateSignals,
}: CommandCenterViewProps) {
  const dailyPct = gaugeWidthPct(account.dailyLossUsedUsd, account.dailyLossLimitUsd);
  const overallPct = gaugeWidthPct(account.overallDdUsedUsd, account.overallDdLimitUsd);
  const profitLockPct = gaugeWidthPct(account.todayProfitUsd, account.dailyProfitCapUsd);
  const qualifyingPct = Math.min(
    100,
    (account.qualifyingDays / Math.max(1, account.requiredQualifyingDays)) * 100,
  );
  const pendingTickets = tickets.filter((t) => t.status === 'pending');

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
            {account.name}
          </h1>
          <p className="mt-0.5 text-sm text-[var(--ink-secondary)]">
            {account.mt5Server} | Login {account.mt5Login} | Reset {account.resetTimezone} (00:00
            UTC+3)
          </p>
        </div>
        <div className="flex items-center gap-3">
          <div className="text-right">
            <div className="text-xs text-[var(--ink-secondary)]">Floating equity</div>
            <div className="font-num text-xl font-semibold text-[var(--ink-primary)]">
              {formatUsd(account.equity)}
            </div>
          </div>
          <StatusBadge status={account.status} />
        </div>
      </div>

      {/* Signature visual element: Compliance Buffer Gauge Band */}
      <section
        aria-label="Compliance buffer gauges"
        className="grid gap-px overflow-hidden rounded-lg border border-[var(--border-hair)] bg-[var(--border-hair)] md:grid-cols-2 xl:grid-cols-4"
      >
        <div className="bg-[var(--bg-surface)] p-4">
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-sm font-medium text-[var(--ink-secondary)]">Daily loss used</span>
            <span className="font-num text-sm font-semibold text-[var(--ink-primary)]">
              {formatUsd(account.dailyLossUsedUsd)} / {formatUsd(account.dailyLossLimitUsd)}
            </span>
          </div>
          <div className="relative mt-3 h-2.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className="h-full rounded-full bg-[var(--safe-fg)]"
              style={{ width: `${dailyPct}%` }}
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-[var(--caution-fg)]"
              style={{ left: '66.7%' }}
              title="Entry halt at 2.0%"
              aria-hidden="true"
            />
            <span
              className="absolute inset-y-0 w-0.5 bg-[var(--halt-fg)]"
              style={{ left: '86.7%' }}
              title="Emergency flatten at 2.6%"
              aria-hidden="true"
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            Entry halt at {formatPctFromFraction(account.dailyLossEntryHaltPct, 1)} | Flatten at{' '}
            {formatPctFromFraction(account.dailyLossFlattenPct, 1)}
          </p>
        </div>

        <div className="bg-[var(--bg-surface)] p-4">
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-sm font-medium text-[var(--ink-secondary)]">
              Trailing drawdown
            </span>
            <span className="font-num text-sm font-semibold text-[var(--ink-primary)]">
              {formatUsd(account.overallDdUsedUsd)} / {formatUsd(account.overallDdLimitUsd)}
            </span>
          </div>
          <div className="mt-3 h-2.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className="h-full rounded-full bg-[var(--accent-brand)]"
              style={{ width: `${overallPct}%` }}
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            Floor {formatUsd(account.trailingFloor)} ({account.trailingLocked ? 'Locked at initial' : 'Trailing'})
          </p>
        </div>

        <div className="bg-[var(--bg-surface)] p-4">
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-sm font-medium text-[var(--ink-secondary)]">
              Daily profit lock
            </span>
            <span className="font-num text-sm font-semibold text-[var(--ink-primary)]">
              {formatUsd(account.todayProfitUsd, true)} / {formatUsd(account.dailyProfitCapUsd)}
            </span>
          </div>
          <div className="mt-3 h-2.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className={`h-full rounded-full ${
                account.dailyProfitLocked ? 'bg-[var(--locked-fg)]' : 'bg-[var(--safe-fg)]'
              }`}
              style={{ width: `${profitLockPct}%` }}
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            Best day share {formatPctFromFraction(account.bestDaySharePct, 1)} (cap{' '}
            {formatPctFromFraction(account.maxDaySharePct, 0)})
          </p>
        </div>

        <div className="bg-[var(--bg-surface)] p-4">
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-sm font-medium text-[var(--ink-secondary)]">Qualifying days</span>
            <span className="font-num text-sm font-semibold text-[var(--ink-primary)]">
              {account.qualifyingDays} / {account.requiredQualifyingDays}
            </span>
          </div>
          <div className="mt-3 h-2.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
            <div
              className="h-full rounded-full bg-[var(--safe-fg)]"
              style={{ width: `${qualifyingPct}%` }}
            />
          </div>
          <p className="mt-2 text-xs text-[var(--ink-secondary)]">
            Minimum {formatUsd(account.minDayProfitUsd)} per day (0.25%)
          </p>
        </div>
      </section>

      <div className="grid gap-5 xl:grid-cols-3">
        <div className="xl:col-span-2">
          <ExposureMatrix account={account} />
        </div>

        <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
          <h2 className="text-base font-semibold text-[var(--ink-primary)]">News blackouts</h2>
          <ul className="mt-3 space-y-2.5">
            {news.map((item) => (
              <li
                key={item.id}
                className={`rounded-md border p-3 text-sm ${
                  item.activeNow
                    ? 'border-[var(--halt-border)] bg-[var(--halt-bg)]'
                    : 'border-[var(--border-hair)] bg-[#fafbfc]'
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="font-semibold text-[var(--ink-primary)]">
                    {item.currency} {item.title}
                  </span>
                  {item.activeNow && (
                    <span className="rounded bg-[var(--halt-fg)] px-1.5 py-0.5 text-xs font-semibold text-white">
                      Active
                    </span>
                  )}
                </div>
                <div className="mt-1 font-num text-xs text-[var(--ink-secondary)]">
                  {item.windowLabel}
                </div>
                <div className="mt-1 text-xs text-[var(--ink-secondary)]">
                  Blocks: {item.affectedPairs.join(', ')}
                </div>
              </li>
            ))}
          </ul>
        </section>
      </div>

      <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-base font-semibold text-[var(--ink-primary)]">Action queue</h2>
          <button
            type="button"
            onClick={onNavigateSignals}
            className="rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-3 py-1.5 text-sm font-medium text-[var(--accent-brand)] hover:bg-[var(--accent-brand-soft)]"
          >
            Open Signal Desk ({pendingTickets.length} pending)
          </button>
        </div>
        {pendingTickets.length === 0 ? (
          <p className="mt-3 text-sm text-[var(--ink-secondary)]">
            No pending tickets for this account.
          </p>
        ) : (
          <ul className="mt-3 divide-y divide-[#e5e9f0]">
            {pendingTickets.map((ticket) => (
              <li
                key={ticket.id}
                className="flex flex-wrap items-center justify-between gap-3 py-3 text-sm"
              >
                <div>
                  <span className="font-semibold text-[var(--ink-primary)]">
                    {ticket.direction === 'long' ? 'Long' : 'Short'} {ticket.symbol}
                  </span>
                  <span className="ml-2 text-xs text-[var(--ink-secondary)]">
                    {ticket.strategyId}
                  </span>
                  <div className="mt-0.5 text-xs text-[var(--ink-secondary)]">
                    {ticket.newsStatus === 'blocked' ? ticket.newsNote : ticket.consistencyImpactNote}
                  </div>
                </div>
                <div className="text-right font-num text-xs">
                  <div className="font-semibold text-[var(--ink-primary)]">
                    {ticket.finalLotSize} lots ({formatUsd(ticket.actualRiskUsd)})
                  </div>
                  <div className="text-[var(--ink-secondary)]">R:R {ticket.rewardToRisk}</div>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
