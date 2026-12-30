import {
  formatContracts,
  formatLots,
  formatPctFromFraction,
  formatUsd,
  gaugeWidthPct,
  isFuturesAccount,
} from '../lib/format';
import type { AccountSummary, NewsBlackoutItem, SignalTicketItem } from '../types/domain';
import { ExposureMatrix } from '../components/ExposureMatrix';
import { LucidComplianceCards } from '../components/LucidComplianceCards';
import { BrokerBadge, PhaseBadge, StatusBadge } from '../components/StatusBadge';

interface CommandCenterViewProps {
  account: AccountSummary;
  news: NewsBlackoutItem[];
  tickets: SignalTicketItem[];
  bridgeConnected: boolean;
  isPreview: boolean;
  onNavigateSignals: () => void;
}

export function CommandCenterView({
  account,
  news,
  tickets,
  bridgeConnected,
  isPreview,
  onNavigateSignals,
}: CommandCenterViewProps) {
  const isFutures = isFuturesAccount(account);
  const dailyPct = gaugeWidthPct(account.dailyLossUsedUsd, account.dailyLossLimitUsd);
  const overallPct = gaugeWidthPct(account.overallDdUsedUsd, account.overallDdLimitUsd);
  const profitLockPct = gaugeWidthPct(account.todayProfitUsd, account.dailyProfitCapUsd);
  const qualifyingPct = Math.min(
    100,
    (account.qualifyingDays / Math.max(1, account.requiredQualifyingDays)) * 100,
  );
  const accountTickets = tickets.filter((t) => t.accountId === account.id);
  const pendingTickets = accountTickets.filter((t) => t.status === 'pending');
  const newsAllowed = account.newsBlackoutEnabled === false;

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <div className="flex flex-wrap items-center gap-2">
            <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
              {account.name}
            </h1>
            <PhaseBadge programType={account.programType} />
            <BrokerBadge
              brokerKind={account.brokerKind}
              bridgeConnected={bridgeConnected}
              isPreview={isPreview}
            />
          </div>
          <p className="mt-0.5 text-sm text-[var(--ink-secondary)]">
            {account.firm} | {account.mt5Server}
            {isFutures
              ? ` | Account ${account.accountLabel ?? account.id}`
              : ` | Login ${account.mt5Login}`}{' '}
            | Reset {account.resetTimezone}
            {isFutures ? ' (18:00 ET reopen)' : ' (00:00 UTC+3)'}
          </p>
        </div>
        <div className="flex items-center gap-3">
          <div className="text-right">
            <div className="text-xs text-[var(--ink-secondary)]">
              {isFutures ? 'Equity (closed ' + formatUsd(account.balance) + ')' : 'Floating equity'}
            </div>
            <div className="font-num text-xl font-semibold text-[var(--ink-primary)]">
              {formatUsd(account.equity)}
            </div>
          </div>
          <StatusBadge status={account.status} />
        </div>
      </div>

      {/* Compliance Buffer Gauges: Lucid Futures vs FX FundingPips */}
      {isFutures ? (
        <LucidComplianceCards account={account} />
      ) : (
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
                style={{
                  left: `${gaugeWidthPct(
                    String(Number(account.sodEquity) * Number(account.dailyLossEntryHaltPct)),
                    account.dailyLossLimitUsd,
                  )}%`,
                }}
                title={`Entry halt at ${formatPctFromFraction(account.dailyLossEntryHaltPct, 1)}`}
                aria-hidden="true"
              />
              <span
                className="absolute inset-y-0 w-0.5 bg-[var(--halt-fg)]"
                style={{
                  left: `${gaugeWidthPct(
                    String(Number(account.sodEquity) * Number(account.dailyLossFlattenPct)),
                    account.dailyLossLimitUsd,
                  )}%`,
                }}
                title={`Emergency flatten at ${formatPctFromFraction(account.dailyLossFlattenPct, 1)}`}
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
              Floor {formatUsd(account.trailingFloor)} (
              {account.trailingLocked ? 'Locked at initial' : 'Trailing'})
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
      )}

      <div className="grid gap-5 xl:grid-cols-3">
        <div className="xl:col-span-2">
          <ExposureMatrix account={account} />
        </div>

        <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
          <h2 className="text-base font-semibold text-[var(--ink-primary)]">
            {newsAllowed ? 'CME Session & News Policy' : 'News blackouts'}
          </h2>
          {newsAllowed ? (
            <div className="mt-3 space-y-3 text-sm text-[var(--ink-secondary)]">
              <div className="rounded-md border border-[var(--safe-border)] bg-[var(--safe-bg)] p-3 text-xs text-[var(--safe-fg)]">
                <strong className="font-semibold">News trading allowed:</strong> Stale or missing FX
                news calendars never block new entries on {account.name}.
              </div>
              <dl className="space-y-1.5 rounded-md border border-[var(--border-hair)] bg-[#fafbfc] p-3 text-xs">
                <div className="flex justify-between gap-2">
                  <dt>RTH session</dt>
                  <dd className="font-num font-medium text-[var(--ink-primary)]">09:30 – 16:00 ET</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt>Entry halt</dt>
                  <dd className="font-num font-medium text-[var(--ink-primary)]">16:30 ET</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt>Auto-flat (engine)</dt>
                  <dd className="font-num font-medium text-[var(--ink-primary)]">16:40 ET</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt>Firm flat cutoff</dt>
                  <dd className="font-num font-medium text-[var(--ink-primary)]">16:45 ET</dd>
                </div>
                <div className="flex justify-between gap-2">
                  <dt>Globex reopen</dt>
                  <dd className="font-num font-medium text-[var(--ink-primary)]">18:00 ET</dd>
                </div>
              </dl>
            </div>
          ) : (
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
          )}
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
            {pendingTickets.map((ticket) => {
              const isFutTicket = ticket.assetClass === 'futures';
              return (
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
                      {isFutTicket
                        ? `${formatContracts(ticket.finalLotSize)} ct (${formatUsd(ticket.actualRiskUsd)})`
                        : `${formatLots(ticket.finalLotSize)} lots (${formatUsd(ticket.actualRiskUsd)})`}
                    </div>
                    <div className="text-[var(--ink-secondary)]">
                      R:R {ticket.rewardToRisk}
                      {ticket.estimatedRtFeesUsd
                        ? ` · RT fees ${formatUsd(ticket.estimatedRtFeesUsd)}`
                        : ''}
                    </div>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </div>
  );
}
