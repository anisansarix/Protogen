import { AlertTriangle, Ban, ShieldCheck } from 'lucide-react';
import {
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
} from '@/components/ui/card';
import { MeterBar } from '@/components/MeterBar';
import { CORRELATION_GROUP_ORDER, CURRENCY_ORDER } from '@/data/sampleState';
import {
  correlationGroupLabel,
  formatPctFromFraction,
  isFuturesAccount,
} from '@/lib/format';
import type { AccountSummary, CorrelationGroup } from '@/types/domain';

interface ExposureMatrixProps {
  account: AccountSummary;
}

export function ExposureMatrix({ account }: ExposureMatrixProps) {
  const isFutures = isFuturesAccount(account);
  const currencyCap = Number(account.maxCurrencyExposurePct);
  const groupCap = Number(account.maxGroupRiskPct ?? account.maxCurrencyExposurePct);
  const blockedGroups = new Set<CorrelationGroup>(account.antiHedgingBlockedGroups ?? []);
  const byGroup = account.correlationExposureByGroup ?? {};
  const visibleGroups = CORRELATION_GROUP_ORDER.filter(
    (g) =>
      g === 'us_equity_index' ||
      g === 'metals' ||
      g === 'energy' ||
      g === 'rates' ||
      byGroup[g] !== undefined ||
      blockedGroups.has(g),
  );

  if (isFutures) {
    return (
      <Card>
        <CardHeader>
          <CardTitle>Exposure</CardTitle>
          <CardAction>
            <span className="font-num text-xs text-muted-foreground">
              {account.openPositionsCount}/{account.maxOpenPositions} open
            </span>
          </CardAction>
        </CardHeader>
        <CardContent>
          <div className="grid gap-2 sm:grid-cols-2">
            {visibleGroups.map((group) => {
              const entry = byGroup[group];
              const totalPct = entry ? Number(entry.totalRiskPct) : 0;
              const widthPct = groupCap > 0 ? Math.min(100, (totalPct / groupCap) * 100) : 0;
              const isBlocked = blockedGroups.has(group) || entry?.blocked === true;
              const staleAlert = entry?.staleSiblingAlert ?? null;
              const openDirs = entry?.openDirections ?? [];

              return (
                <div
                  key={group}
                  className={
                    staleAlert
                      ? 'flex flex-col gap-1.5 rounded-lg border border-destructive-border bg-destructive-surface p-3'
                      : isBlocked
                        ? 'flex flex-col gap-1.5 rounded-lg border border-caution-border bg-caution-surface p-3'
                        : 'flex flex-col gap-1.5 rounded-lg border bg-muted/30 p-3'
                  }
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                      {staleAlert ? (
                        <AlertTriangle className="size-3.5 text-destructive" aria-hidden="true" />
                      ) : isBlocked ? (
                        <Ban className="size-3.5 text-caution" aria-hidden="true" />
                      ) : (
                        <ShieldCheck className="size-3.5 text-safe" aria-hidden="true" />
                      )}
                      {correlationGroupLabel(group)}
                    </span>
                    <span className="font-num text-xs font-medium text-foreground">
                      {formatPctFromFraction(entry?.totalRiskPct ?? '0.0000', 2)}
                    </span>
                  </div>
                  <MeterBar
                    size="sm"
                    valuePct={widthPct}
                    tone={staleAlert ? 'halt' : isBlocked ? 'caution' : 'safe'}
                    label={`${correlationGroupLabel(group)} risk`}
                  />
                  <span className="text-[11px] text-muted-foreground">
                    {openDirs.length > 0 ? openDirs.join('/').toUpperCase() : 'Flat'}
                    {entry?.microEquivalents ? ` · ${entry.microEquivalents} μeq` : ''}
                  </span>
                </div>
              );
            })}
          </div>
        </CardContent>
      </Card>
    );
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>Currency exposure</CardTitle>
        <CardAction>
          <span className="font-num text-xs text-muted-foreground">
            {account.openPositionsCount}/{account.maxOpenPositions} open · cap{' '}
            {formatPctFromFraction(account.maxCurrencyExposurePct)}
          </span>
        </CardAction>
      </CardHeader>
      <CardContent>
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-5">
          {CURRENCY_ORDER.map((currency) => {
            const raw = account.netExposureByCurrency[currency];
            const num = Number(raw);
            const absRatio =
              currencyCap > 0 ? Math.min(100, (Math.abs(num) / currencyCap) * 100) : 0;
            const isHigh = currencyCap > 0 && Math.abs(num) >= currencyCap * 0.8;

            return (
              <div
                key={currency}
                className={
                  isHigh
                    ? 'flex flex-col gap-1.5 rounded-lg border border-caution-border bg-caution-surface px-3 py-2'
                    : 'flex flex-col gap-1.5 rounded-lg border bg-muted/30 px-3 py-2'
                }
              >
                <div className="flex items-center justify-between gap-1 text-xs">
                  <span className="font-medium text-foreground">{currency}</span>
                  <span
                    className={
                      num === 0
                        ? 'font-num text-muted-foreground'
                        : num > 0
                          ? 'font-num font-medium text-safe'
                          : 'font-num font-medium text-destructive'
                    }
                  >
                    {formatPctFromFraction(raw, 2, true)}
                  </span>
                </div>
                <MeterBar
                  size="sm"
                  valuePct={absRatio}
                  tone={
                    isHigh ? 'caution' : num > 0 ? 'safe' : num < 0 ? 'halt' : 'transparent'
                  }
                  label={`${currency} exposure`}
                />
              </div>
            );
          })}
        </div>
      </CardContent>
    </Card>
  );
}
