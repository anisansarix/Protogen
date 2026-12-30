import { ArrowRight } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
} from '@/components/ui/card';
import { Separator } from '@/components/ui/separator';
import { ExposureMatrix } from '@/components/ExposureMatrix';
import { LucidComplianceCards } from '@/components/LucidComplianceCards';
import { MeterBar } from '@/components/MeterBar';
import { PhaseBadge, SemanticBadge, StatusBadge } from '@/components/StatusBadge';
import {
  formatContracts,
  formatLots,
  formatPctFromFraction,
  formatUsd,
  gaugeWidthPct,
  isFuturesAccount,
} from '@/lib/format';
import type { AccountSummary, NewsBlackoutItem, SignalTicketItem } from '@/types/domain';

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
  const pendingTickets = tickets.filter(
    (t) => t.accountId === account.id && t.status === 'pending',
  );
  const newsAllowed = account.newsBlackoutEnabled === false;

  return (
    <div className="flex flex-col gap-5">
      <header className="flex flex-wrap items-center justify-between gap-4">
        <div className="flex flex-col gap-1">
          <div className="flex flex-wrap items-center gap-2">
            <h1
              id="main-heading"
              tabIndex={-1}
              className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl"
            >
              {account.name}
            </h1>
            <PhaseBadge programType={account.programType} />
          </div>
          <span className="text-xs text-muted-foreground">
            {account.firm} · {account.mt5Server}
          </span>
        </div>

        <div className="flex items-center gap-3">
          <div className="flex flex-col items-end">
            <span className="text-[11px] text-muted-foreground">Equity</span>
            <span className="font-num text-xl font-semibold tracking-tight text-foreground">
              {formatUsd(account.equity)}
            </span>
          </div>
          <Separator orientation="vertical" className="h-8" />
          <StatusBadge status={account.status} />
        </div>
      </header>

      {isFutures ? (
        <LucidComplianceCards account={account} />
      ) : (
        <section
          aria-label="Compliance buffer gauges"
          className="grid gap-px overflow-hidden rounded-lg border bg-border md:grid-cols-2 xl:grid-cols-4"
        >
          <div className="flex flex-col gap-2 bg-card p-4">
            <span className="text-xs text-muted-foreground">Daily loss</span>
            <div className="flex items-baseline gap-1.5 font-num">
              <span className="text-xl font-semibold tracking-tight text-foreground">
                {formatUsd(account.dailyLossUsedUsd)}
              </span>
              <span className="text-xs text-muted-foreground">
                / {formatUsd(account.dailyLossLimitUsd)}
              </span>
            </div>
            <MeterBar
              valuePct={dailyPct}
              tone={dailyPct >= 75 ? 'halt' : dailyPct >= 50 ? 'caution' : 'safe'}
              label="Daily loss limit usage"
            />
          </div>

          <div className="flex flex-col gap-2 bg-card p-4">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs text-muted-foreground">Trailing DD</span>
              <span className="font-num text-[11px] text-muted-foreground">
                {account.trailingLocked ? 'Locked' : formatUsd(account.trailingFloor)}
              </span>
            </div>
            <div className="flex items-baseline gap-1.5 font-num">
              <span className="text-xl font-semibold tracking-tight text-foreground">
                {formatUsd(account.overallDdUsedUsd)}
              </span>
              <span className="text-xs text-muted-foreground">
                / {formatUsd(account.overallDdLimitUsd)}
              </span>
            </div>
            <MeterBar
              valuePct={overallPct}
              tone={overallPct >= 75 ? 'halt' : overallPct >= 50 ? 'caution' : 'chart'}
              label="Trailing drawdown usage"
            />
          </div>

          <div className="flex flex-col gap-2 bg-card p-4">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs text-muted-foreground">Profit lock</span>
              <span className="font-num text-[11px] text-muted-foreground">
                Best {formatPctFromFraction(account.bestDaySharePct, 0)}
              </span>
            </div>
            <div className="flex items-baseline gap-1.5 font-num">
              <span className="text-xl font-semibold tracking-tight text-foreground">
                {formatUsd(account.todayProfitUsd, true)}
              </span>
              <span className="text-xs text-muted-foreground">
                / {formatUsd(account.dailyProfitCapUsd)}
              </span>
            </div>
            <MeterBar
              valuePct={profitLockPct}
              tone={account.dailyProfitLocked ? 'locked' : 'primary'}
              label="Daily profit lock usage"
            />
          </div>

          <div className="flex flex-col gap-2 bg-card p-4">
            <span className="text-xs text-muted-foreground">Qualifying days</span>
            <div className="font-num text-xl font-semibold tracking-tight text-foreground">
              {account.qualifyingDays} / {account.requiredQualifyingDays}
            </div>
            <MeterBar
              valuePct={qualifyingPct}
              tone="safe"
              label="Qualifying trading days progress"
            />
          </div>
        </section>
      )}

      <div className="grid gap-4 xl:grid-cols-3">
        <div className="xl:col-span-2">
          <ExposureMatrix account={account} />
        </div>

        <Card>
          <CardHeader>
            <CardTitle>{newsAllowed ? 'Session times' : 'News'}</CardTitle>
          </CardHeader>
          <CardContent>
            {newsAllowed ? (
              <dl className="flex flex-col gap-2 text-xs">
                <div className="flex justify-between gap-2">
                  <dt className="text-muted-foreground">RTH</dt>
                  <dd className="font-num font-medium">09:30 – 16:00 ET</dd>
                </div>
                <Separator />
                <div className="flex justify-between gap-2">
                  <dt className="text-muted-foreground">Entry halt</dt>
                  <dd className="font-num font-medium">16:30 ET</dd>
                </div>
                <Separator />
                <div className="flex justify-between gap-2">
                  <dt className="text-muted-foreground">Auto-flat</dt>
                  <dd className="font-num font-medium">16:40 ET</dd>
                </div>
                <Separator />
                <div className="flex justify-between gap-2">
                  <dt className="text-muted-foreground">Reopen</dt>
                  <dd className="font-num font-medium">18:00 ET</dd>
                </div>
              </dl>
            ) : news.length === 0 ? (
              <p className="text-xs text-muted-foreground">No blackout events loaded.</p>
            ) : (
              <ul className="flex flex-col gap-2">
                {news.map((item) => (
                  <li
                    key={item.id}
                    className={
                      item.activeNow
                        ? 'flex items-center justify-between gap-2 rounded-md border border-destructive-border bg-destructive-surface px-3 py-2 text-xs'
                        : 'flex items-center justify-between gap-2 rounded-md border bg-muted/30 px-3 py-2 text-xs'
                    }
                  >
                    <span className="truncate font-medium text-foreground">
                      {item.currency} {item.title}
                    </span>
                    {item.activeNow ? (
                      <SemanticBadge tone="halt">Active</SemanticBadge>
                    ) : (
                      <span className="shrink-0 font-num text-[11px] text-muted-foreground">
                        {item.eventTimeUtc.slice(11, 16)}Z
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </CardContent>
        </Card>
      </div>

      <Card>
        <CardHeader>
          <CardTitle>Pending signals</CardTitle>
          <CardAction>
            <Button variant="outline" size="sm" onClick={onNavigateSignals}>
              View desk ({pendingTickets.length})
              <ArrowRight data-icon="inline-end" aria-hidden="true" />
            </Button>
          </CardAction>
        </CardHeader>
        <CardContent>
          {pendingTickets.length === 0 ? (
            <p className="text-xs text-muted-foreground">No pending signals.</p>
          ) : (
            <ul className="flex flex-col divide-y">
              {pendingTickets.map((ticket) => (
                <li
                  key={ticket.id}
                  className="flex items-center justify-between gap-3 py-2.5 text-xs first:pt-0 last:pb-0"
                >
                  <div className="flex items-center gap-2">
                    <SemanticBadge tone={ticket.direction === 'long' ? 'safe' : 'halt'}>
                      {ticket.direction === 'long' ? 'Long' : 'Short'}
                    </SemanticBadge>
                    <span className="font-medium text-foreground">{ticket.symbol}</span>
                  </div>
                  <span className="font-num font-medium text-foreground">
                    {ticket.assetClass === 'futures'
                      ? `${formatContracts(ticket.finalLotSize)} ct`
                      : `${formatLots(ticket.finalLotSize)} lots`}{' '}
                    · {formatUsd(ticket.actualRiskUsd)}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
