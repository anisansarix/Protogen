import { Check, ChevronDown, Lock } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from '@/components/ui/card';
import { PhaseBadge, StatusBadge } from '@/components/StatusBadge';
import { formatPctFromFraction, formatUsd, isFuturesAccount } from '@/lib/format';
import type { AccountSummary } from '@/types/domain';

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
  onSelectAccount,
}: AccountsPayoutViewProps) {
  return (
    <div className="flex flex-col gap-5">
      <h1
        id="main-heading"
        tabIndex={-1}
        className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl"
      >
        Accounts
      </h1>

      <div className="grid gap-4 lg:grid-cols-2">
        {accounts.map((acc) => {
          const isFutures = isFuturesAccount(acc);
          const isSelected = acc.id === selectedAccountId;
          const totalProfit = Number(acc.totalProfitUsd);
          const bestDay = Number(acc.bestDayProfitUsd);
          const maxShare = Number(acc.maxDaySharePct);
          const reqTotal = maxShare > 0 ? bestDay / maxShare : 0;
          const extraNeeded = Math.max(0, reqTotal - totalProfit);
          const activeDll = acc.activeDailyLossLimitUsd ?? acc.dailyLossLimitUsd;

          return (
            <Card key={acc.id} className={isSelected ? 'ring-2 ring-primary' : undefined}>
              <CardHeader>
                <div className="flex flex-wrap items-center gap-2">
                  <CardTitle>{acc.name}</CardTitle>
                  <PhaseBadge programType={acc.programType} />
                </div>
                <CardDescription>
                  {acc.firm} · {acc.mt5Server}
                </CardDescription>
                <CardAction>
                  <StatusBadge status={acc.status} />
                </CardAction>
              </CardHeader>

              <CardContent className="flex flex-col gap-3">
                <dl className="grid grid-cols-2 gap-2.5">
                  <div className="rounded-lg border bg-muted/30 p-3">
                    <dt className="text-[11px] text-muted-foreground">Equity</dt>
                    <dd className="mt-0.5 font-num text-sm font-semibold text-foreground">
                      {formatUsd(acc.equity)}
                    </dd>
                  </div>
                  <div className="rounded-lg border bg-muted/30 p-3">
                    <dt className="text-[11px] text-muted-foreground">Floor</dt>
                    <dd className="mt-0.5 flex items-center gap-1 font-num text-sm font-semibold text-foreground">
                      {(acc.trailingLocked || acc.mllLockedAtUsd) && (
                        <Lock className="size-3 text-safe" aria-hidden="true" />
                      )}
                      {formatUsd(acc.trailingFloor)}
                    </dd>
                  </div>
                  <div className="rounded-lg border bg-muted/30 p-3">
                    <dt className="text-[11px] text-muted-foreground">
                      {isFutures ? 'DLL' : 'Profit'}
                    </dt>
                    <dd className="mt-0.5 font-num text-sm font-semibold text-foreground">
                      {isFutures ? formatUsd(activeDll) : formatUsd(acc.totalProfitUsd, true)}
                    </dd>
                  </div>
                  <div className="rounded-lg border bg-muted/30 p-3">
                    <dt className="text-[11px] text-muted-foreground">Days</dt>
                    <dd className="mt-0.5 font-num text-sm font-semibold text-foreground">
                      {acc.qualifyingDays} / {acc.requiredQualifyingDays}
                    </dd>
                  </div>
                </dl>

                <details className="group rounded-lg border">
                  <summary className="flex cursor-pointer list-none items-center justify-between px-3 py-2 text-xs text-muted-foreground hover:text-foreground">
                    <span>Payout &amp; rules</span>
                    <ChevronDown
                      className="size-3.5 transition-transform group-open:rotate-180"
                      aria-hidden="true"
                    />
                  </summary>
                  <p className="border-t px-3 py-2.5 text-xs text-muted-foreground">
                    {isFutures
                      ? `Scaling ${acc.microEquivalentUsed ?? 0}/${acc.scalingCapMicros ?? 40} μeq · Withdrawable ${formatUsd(acc.withdrawablePayoutUsd ?? '0.00')} · Microscalp ${formatPctFromFraction(acc.microscalpProfitSharePct ?? '0', 1)}.`
                      : extraNeeded > 0
                        ? `Best day ${formatPctFromFraction(acc.bestDaySharePct, 1)} (cap ${formatPctFromFraction(acc.maxDaySharePct, 0)}). Need +${formatUsd(extraNeeded.toFixed(2))} more profit.`
                        : `Consistency met (${formatPctFromFraction(acc.bestDaySharePct, 1)} / ${formatPctFromFraction(acc.maxDaySharePct, 0)}).`}
                  </p>
                </details>
              </CardContent>

              <CardFooter className="justify-end border-t">
                <Button
                  variant={isSelected ? 'default' : 'outline'}
                  size="sm"
                  onClick={() => onSelectAccount(acc.id)}
                >
                  {isSelected && <Check data-icon="inline-start" aria-hidden="true" />}
                  {isSelected ? 'Active' : 'Select'}
                </Button>
              </CardFooter>
            </Card>
          );
        })}
      </div>
    </div>
  );
}
