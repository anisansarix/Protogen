import { AlertTriangle, Ban, ShieldCheck } from 'lucide-react';
import { CORRELATION_GROUP_ORDER, CURRENCY_ORDER } from '../data/sampleState';
import {
  correlationGroupLabel,
  formatPctFromFraction,
  isFuturesAccount,
} from '../lib/format';
import type { AccountSummary, CorrelationGroup } from '../types/domain';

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

  return (
    <div className="space-y-4">
      {isFutures && (
        <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <h2 className="text-base font-semibold text-[var(--ink-primary)]">
              Correlation-group exposure &amp; anti-hedging
            </h2>
            <span className="text-xs text-[var(--ink-secondary)]">
              Group cap: {formatPctFromFraction(account.maxGroupRiskPct ?? account.maxCurrencyExposurePct)} | Total cap:{' '}
              {formatPctFromFraction(account.maxTotalOpenRiskPct)} | Open:{' '}
              {account.openPositionsCount}/{account.maxOpenPositions}
            </span>
          </div>

          <div className="mt-4 grid gap-3 sm:grid-cols-2">
            {visibleGroups.map((group) => {
              const entry = byGroup[group];
              const totalPct = entry ? Number(entry.totalRiskPct) : 0;
              const widthPct = groupCap > 0 ? Math.min(100, (totalPct / groupCap) * 100) : 0;
              const isBlocked = blockedGroups.has(group) || entry?.blocked === true;
              const staleAlert = entry?.staleSiblingAlert ?? null;
              const openDirs = entry?.openDirections ?? [];
              const symbols = entry?.symbols ?? [];

              return (
                <div
                  key={group}
                  className={`rounded-md border p-3.5 ${
                    staleAlert
                      ? 'border-[var(--halt-border)] bg-[var(--halt-bg)]'
                      : isBlocked
                        ? 'border-[var(--caution-border)] bg-[var(--caution-bg)]'
                        : 'border-[var(--border-hair)] bg-[#fafbfc]'
                  }`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 text-sm font-semibold text-[var(--ink-primary)]">
                      {staleAlert ? (
                        <AlertTriangle
                          className="h-3.5 w-3.5 text-[var(--halt-fg)]"
                          aria-hidden="true"
                        />
                      ) : isBlocked ? (
                        <Ban
                          className="h-3.5 w-3.5 text-[var(--caution-fg)]"
                          aria-hidden="true"
                        />
                      ) : (
                        <ShieldCheck
                          className="h-3.5 w-3.5 text-[var(--safe-fg)]"
                          aria-hidden="true"
                        />
                      )}
                      <span>{correlationGroupLabel(group)}</span>
                    </div>
                    <span className="font-num text-xs font-semibold text-[var(--ink-primary)]">
                      {formatPctFromFraction(entry?.totalRiskPct ?? '0.0000', 2)} (
                      {entry?.microEquivalents ?? 0} μeq)
                    </span>
                  </div>

                  <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                    <div
                      className={`h-full rounded-full ${
                        staleAlert
                          ? 'bg-[var(--halt-fg)]'
                          : isBlocked
                            ? 'bg-[var(--caution-fg)]'
                            : 'bg-[var(--safe-fg)]'
                      }`}
                      style={{ width: `${widthPct}%` }}
                    />
                  </div>

                  <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--ink-secondary)]">
                    <span className="font-num">
                      Long {formatPctFromFraction(entry?.longRiskPct ?? '0.0000', 2)} | Short{' '}
                      {formatPctFromFraction(entry?.shortRiskPct ?? '0.0000', 2)}
                    </span>
                    <span>
                      {openDirs.length > 0
                        ? `${openDirs.map((d) => d.toUpperCase()).join('/')} ${symbols.length > 0 ? `(${symbols.join(', ')})` : ''}`
                        : 'Flat'}
                    </span>
                  </div>

                  {entry?.blockReason && (
                    <p className="mt-2 text-xs font-medium text-[var(--caution-fg)]">
                      {entry.blockReason}
                    </p>
                  )}
                  {staleAlert && (
                    <p className="mt-1 text-xs font-semibold text-[var(--halt-fg)]">
                      {staleAlert}
                    </p>
                  )}
                </div>
              );
            })}
          </div>

          {account.antiHedgingNotes && account.antiHedgingNotes.length > 0 && (
            <ul className="mt-3 space-y-1 border-t border-[#e5e9f0] pt-3 text-xs text-[var(--ink-secondary)]">
              {account.antiHedgingNotes.map((note) => (
                <li key={note}>• {note}</li>
              ))}
            </ul>
          )}
        </section>
      )}

      {!isFutures && (
        <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <h2 className="text-base font-semibold text-[var(--ink-primary)]">
              Net currency exposure
            </h2>
            <span className="text-xs text-[var(--ink-secondary)]">
              Cap per currency: {formatPctFromFraction(account.maxCurrencyExposurePct)} | Open:{' '}
              {account.openPositionsCount}/{account.maxOpenPositions}
            </span>
          </div>

          <div className="mt-4 grid grid-cols-2 gap-2.5 sm:grid-cols-5">
            {CURRENCY_ORDER.map((currency) => {
              const raw = account.netExposureByCurrency[currency];
              const num = Number(raw);
              const absRatio =
                currencyCap > 0 ? Math.min(100, (Math.abs(num) / currencyCap) * 100) : 0;
              const isHigh = currencyCap > 0 && Math.abs(num) >= currencyCap * 0.8;
              const isFlat = num === 0;

              return (
                <div
                  key={currency}
                  className={`rounded-md border px-3 py-2.5 ${
                    isHigh
                      ? 'border-[var(--caution-border)] bg-[var(--caution-bg)]'
                      : 'border-[var(--border-hair)] bg-[#fafbfc]'
                  }`}
                >
                  <div className="flex items-center justify-between text-xs">
                    <span className="font-semibold text-[var(--ink-primary)]">{currency}</span>
                    <span
                      className={`font-num font-medium ${
                        isFlat
                          ? 'text-[var(--ink-muted)]'
                          : num > 0
                            ? 'text-[var(--safe-fg)]'
                            : 'text-[var(--halt-fg)]'
                      }`}
                    >
                      {formatPctFromFraction(raw, 2, true)}
                    </span>
                  </div>
                  <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                    <div
                      className={`h-full rounded-full ${
                        isHigh
                          ? 'bg-[var(--caution-fg)]'
                          : num > 0
                            ? 'bg-[var(--safe-fg)]'
                            : num < 0
                              ? 'bg-[var(--halt-fg)]'
                              : 'bg-transparent'
                      }`}
                      style={{ width: `${absRatio}%` }}
                    />
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      )}
    </div>
  );
}
