import { useState } from 'react';
import { formatPctFromFraction, formatUsd } from '../lib/format';
import type { AttributionRow } from '../types/domain';

interface AttributionViewProps {
  rows: AttributionRow[];
}

export function AttributionView({ rows }: AttributionViewProps) {
  const [bucket, setBucket] = useState<'all' | 'pair' | 'session'>('all');
  const filtered = bucket === 'all' ? rows : rows.filter((r) => r.bucket === bucket);

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div>
          <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
            Portfolio &amp; Attribution
          </h1>
          <p className="mt-1 text-sm text-[var(--ink-secondary)]">
            Performance and slippage audit grouped by FX pair and DST-aware session.
          </p>
        </div>
        <div className="flex gap-1.5" role="group" aria-label="Filter attribution bucket">
          {(['all', 'pair', 'session'] as const).map((item) => (
            <button
              key={item}
              type="button"
              aria-pressed={bucket === item}
              onClick={() => setBucket(item)}
              className={`rounded-md border px-3 py-1.5 text-sm font-medium ${
                bucket === item
                  ? 'border-[var(--accent-brand)] bg-[var(--accent-brand-soft)] text-[var(--accent-brand)]'
                  : 'border-[var(--border-hair)] bg-[var(--bg-surface)] text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)]'
              }`}
            >
              {item === 'all' ? 'All' : item === 'pair' ? 'By pair' : 'By session'}
            </button>
          ))}
        </div>
      </div>

      <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)]">
        <div
          tabIndex={0}
          role="region"
          aria-labelledby="attribution-caption"
          className="pg-table-wrapper"
        >
          <table className="pg-table">
            <caption id="attribution-caption" className="visually-hidden">
              Portfolio attribution metrics by pair and session
            </caption>
            <thead>
              <tr>
                <th scope="col">Group</th>
                <th scope="col">Bucket</th>
                <th scope="col">Trades</th>
                <th scope="col">Win rate</th>
                <th scope="col">Profit factor</th>
                <th scope="col">Expectancy (R)</th>
                <th scope="col">Avg slippage</th>
                <th scope="col">Net PnL</th>
              </tr>
            </thead>
            <tbody>
              {filtered.length === 0 ? (
                <tr>
                  <td
                    colSpan={8}
                    className="py-6 text-center text-sm text-[var(--ink-secondary)]"
                  >
                    No live attribution trades recorded yet.
                  </td>
                </tr>
              ) : (
                filtered.map((row) => (
                <tr key={row.id}>
                  <th scope="row">{row.group}</th>
                  <td data-label="Bucket">{row.bucket === 'pair' ? 'Pair' : 'Session'}</td>
                  <td data-label="Trades" className="font-num">
                    {row.trades}
                  </td>
                  <td data-label="Win rate" className="font-num">
                    {formatPctFromFraction(row.winRatePct, 1)}
                  </td>
                  <td data-label="Profit factor" className="font-num">
                    {row.profitFactor}
                  </td>
                  <td data-label="Expectancy (R)" className="font-num">
                    +{row.expectancyR}R
                  </td>
                  <td data-label="Avg slippage" className="font-num">
                    {row.avgSlippagePips} pips
                  </td>
                  <td
                    data-label="Net PnL"
                    className="font-num font-semibold text-[var(--safe-fg)]"
                  >
                    {formatUsd(row.netPnlUsd, true)}
                  </td>
                </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
