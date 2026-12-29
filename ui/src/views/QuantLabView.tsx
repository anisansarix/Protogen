import { formatPctFromFraction } from '../lib/format';
import type { StrategyValidationRow } from '../types/domain';

interface QuantLabViewProps {
  strategies: StrategyValidationRow[];
}

export function QuantLabView({ strategies }: QuantLabViewProps) {
  return (
    <div className="space-y-5">
      <div>
        <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
          Quant Lab
        </h1>
        <p className="mt-1 text-sm text-[var(--ink-secondary)]">
          Strict walk-forward promotion gates: at least 150 OOS trades, IS PF &gt; 1.0, OOS PF ≥
          1.25, 1.5x cost-stress PF &gt; 1.05, and max trailing DD ≤ 3.0%.
        </p>
      </div>

      <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)]">
        <div
          tabIndex={0}
          role="region"
          aria-labelledby="quant-caption"
          className="pg-table-wrapper"
        >
          <table className="pg-table">
            <caption id="quant-caption" className="visually-hidden">
              Strategy out-of-sample walk-forward validation and survival gates
            </caption>
            <thead>
              <tr>
                <th scope="col">Strategy</th>
                <th scope="col">Pairs</th>
                <th scope="col">OOS trades</th>
                <th scope="col">IS PF</th>
                <th scope="col">OOS PF</th>
                <th scope="col">1.5x Stress PF</th>
                <th scope="col">Max DD</th>
                <th scope="col">Survival prob</th>
                <th scope="col">Gate</th>
              </tr>
            </thead>
            <tbody>
              {strategies.map((st) => (
                <tr key={st.id}>
                  <th scope="row">{st.name}</th>
                  <td data-label="Pairs">{st.pairs}</td>
                  <td data-label="OOS trades" className="font-num">
                    {st.oosTrades}
                  </td>
                  <td data-label="IS PF" className="font-num">
                    {st.inSamplePf}
                  </td>
                  <td data-label="OOS PF" className="font-num font-semibold">
                    {st.oosPf}
                  </td>
                  <td data-label="1.5x Stress PF" className="font-num">
                    {st.stressPf15x}
                  </td>
                  <td data-label="Max DD" className="font-num">
                    {formatPctFromFraction(st.maxTrailingDdPct, 2)}
                  </td>
                  <td data-label="Survival prob" className="font-num">
                    {formatPctFromFraction(st.survivalProbPct, 1)}
                  </td>
                  <td data-label="Gate">
                    <span
                      className={`inline-flex rounded-full border px-2.5 py-0.5 text-xs font-semibold ${
                        st.gateStatus === 'demo_approved'
                          ? 'border-[var(--safe-border)] bg-[var(--safe-bg)] text-[var(--safe-fg)]'
                          : st.gateStatus === 'research'
                            ? 'border-[var(--caution-border)] bg-[var(--caution-bg)] text-[var(--caution-fg)]'
                            : 'border-[var(--halt-border)] bg-[var(--halt-bg)] text-[var(--halt-fg)]'
                      }`}
                    >
                      {st.gateStatus === 'demo_approved'
                        ? 'Demo approved'
                        : st.gateStatus === 'research'
                          ? 'Research'
                          : 'Rejected'}
                    </span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
