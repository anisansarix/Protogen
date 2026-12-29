import { CURRENCY_ORDER } from '../data/sampleState';
import { formatPctFromFraction } from '../lib/format';
import type { AccountSummary } from '../types/domain';

interface ExposureMatrixProps {
  account: AccountSummary;
}

export function ExposureMatrix({ account }: ExposureMatrixProps) {
  const cap = Number(account.maxCurrencyExposurePct);

  return (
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
          const absRatio = cap > 0 ? Math.min(100, (Math.abs(num) / cap) * 100) : 0;
          const isHigh = cap > 0 && Math.abs(num) >= cap * 0.8;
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
  );
}
