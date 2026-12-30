import { useState } from 'react';
import type { LiveBacktestRunDto, LiveQuantRunPayload } from '../lib/api';
import { formatPctFromFraction } from '../lib/format';
import type { StrategyValidationRow } from '../types/domain';

interface QuantLabViewProps {
  strategies: StrategyValidationRow[];
  liveOnline: boolean;
  liveRuns: LiveBacktestRunDto[];
  onRunEvaluation: (payload: LiveQuantRunPayload) => Promise<{ ok: boolean; error?: string }>;
}

export function QuantLabView({
  strategies,
  liveOnline,
  liveRuns,
  onRunEvaluation,
}: QuantLabViewProps) {
  const [strategyId, setStrategyId] = useState('asian_sweep');
  const [firmProfileId, setFirmProfileId] = useState('fundingpips_zero_25k');
  const [symbolsInput, setSymbolsInput] = useState('EURUSD,GBPUSD');
  const [walkForward, setWalkForward] = useState(true);
  const [mcSims, setMcSims] = useState('500');
  const [researchNoHalt, setResearchNoHalt] = useState(false);
  const [running, setRunning] = useState(false);
  const [runMessage, setRunMessage] = useState<string | null>(null);

  async function handleRun(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const symbols = symbolsInput
      .split(',')
      .map((s) => s.trim().toUpperCase())
      .filter((s) => s.length > 0);
    if (symbols.length === 0) {
      setRunMessage('Enter at least one symbol (e.g., EURUSD,GBPUSD or MES,MNQ).');
      return;
    }
    const parsedMc = Number.parseInt(mcSims, 10);
    setRunning(true);
    setRunMessage(null);
    const result = await onRunEvaluation({
      strategy_id: strategyId,
      symbols,
      firm_profile_id: firmProfileId,
      server_tz: firmProfileId.startsWith('lucid') ? 'America/New_York' : 'Europe/Athens',
      walk_forward: walkForward,
      mc_sims: Number.isFinite(parsedMc) && parsedMc > 0 ? parsedMc : null,
      research_no_halt: researchNoHalt,
    });
    setRunning(false);
    setRunMessage(
      result.ok
        ? 'Evaluation complete and saved to SQLite backtest_runs.'
        : `Evaluation failed: ${result.error ?? 'unknown error'}`,
    );
  }

  return (
    <div className="space-y-5">
      <div>
        <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
          Quant Lab
        </h1>
        <p className="mt-1 text-sm text-[var(--ink-secondary)]">
          Strict walk-forward promotion gates: &ge;150 OOS trades, IS PF &gt; 1.0, OOS PF &ge; 1.25,
          1.5x cost-stress PF &gt; 1.05, FX max DD &le; 3.0% (3x Wed swap required) / Lucid Futures
          max DD &le; 2.40% (zero swap, 0% microscalp breach).
        </p>
      </div>

      <section className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-5">
        <h2 className="text-base font-semibold text-[var(--ink-primary)]">
          Run Rust Strategy Evaluation
        </h2>
        <form onSubmit={(e) => void handleRun(e)} className="mt-3 grid gap-3 md:grid-cols-5">
          <label className="text-xs font-medium text-[var(--ink-secondary)]">
            Firm Profile
            <select
              value={firmProfileId}
              onChange={(e) => setFirmProfileId(e.target.value)}
              className="mt-1 block w-full rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-sm text-[var(--ink-primary)]"
            >
              <option value="fundingpips_zero_25k">fundingpips_zero_25k</option>
              <option value="lucid_flex_50k_eval">lucid_flex_50k_eval</option>
              <option value="lucid_flex_50k_funded">lucid_flex_50k_funded</option>
              <option value="lucid_pro_50k_eval">lucid_pro_50k_eval</option>
              <option value="lucid_pro_50k_funded">lucid_pro_50k_funded</option>
            </select>
          </label>
          <label className="text-xs font-medium text-[var(--ink-secondary)]">
            Strategy
            <select
              value={strategyId}
              onChange={(e) => setStrategyId(e.target.value)}
              className="mt-1 block w-full rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-sm text-[var(--ink-primary)]"
            >
              <option value="asian_sweep">asian_sweep (FX)</option>
              <option value="london_pullback">london_pullback (FX)</option>
              <option value="donchian_trend">donchian_trend (FX/Gold)</option>
              <option value="tsmom_h4">tsmom_h4 (FX H4)</option>
              <option value="swing_ema_pullback">swing_ema_pullback (FX)</option>
              <option value="mean_reversion_bb">mean_reversion_bb (FX)</option>
              <option value="london_orb_trend">london_orb_trend (FX)</option>
              <option value="prev_day_breakout">prev_day_breakout (FX)</option>
              <option value="opening_fade_reversion">opening_fade_reversion (FX)</option>
              <option value="ny_momentum">ny_momentum (FX)</option>
              <option value="vol_squeeze_breakout">vol_squeeze_breakout (FX)</option>
              <option value="ny_orb_trend">ny_orb_trend (Futures)</option>
              <option value="vwap_prevday_fade">vwap_prevday_fade (Futures)</option>
              <option value="gold_ny_pullback">gold_ny_pullback (MGC)</option>
            </select>
          </label>
          <label className="text-xs font-medium text-[var(--ink-secondary)]">
            Symbols (CSV)
            <input
              type="text"
              value={symbolsInput}
              onChange={(e) => setSymbolsInput(e.target.value)}
              placeholder="EURUSD,GBPUSD"
              className="mt-1 block w-full rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-sm text-[var(--ink-primary)]"
            />
          </label>
          <label className="text-xs font-medium text-[var(--ink-secondary)]">
            Monte Carlo sims
            <input
              type="number"
              min={0}
              max={5000}
              value={mcSims}
              onChange={(e) => setMcSims(e.target.value)}
              className="mt-1 block w-full rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-num text-sm text-[var(--ink-primary)]"
            />
          </label>
          <div className="flex items-end">
            <button
              type="submit"
              disabled={!liveOnline || running}
              className="w-full rounded-md bg-[var(--accent-brand)] px-4 py-2 text-sm font-semibold text-white hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {running ? 'Running…' : liveOnline ? 'Run evaluation' : 'pg-server offline'}
            </button>
          </div>
          <div className="flex flex-wrap items-center gap-4 md:col-span-5">
            <label className="inline-flex items-center gap-2 text-xs text-[var(--ink-secondary)]">
              <input
                type="checkbox"
                checked={walkForward}
                onChange={(e) => setWalkForward(e.target.checked)}
              />
              Walk-forward OOS validation (with purge gap)
            </label>
            <label className="inline-flex items-center gap-2 text-xs text-[var(--caution-fg)]">
              <input
                type="checkbox"
                checked={researchNoHalt}
                onChange={(e) => setResearchNoHalt(e.target.checked)}
              />
              Research-only mode (bypass compliance halt; never for demo approval)
            </label>
          </div>
        </form>
        {runMessage && (
          <p role="status" className="mt-3 text-sm text-[var(--ink-primary)]">
            {runMessage}
          </p>
        )}
      </section>

      {liveOnline && liveRuns.length === 0 && (
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)] p-6 text-center text-sm text-[var(--ink-secondary)]">
          No saved evaluation runs in SQLite yet. Run an evaluation above to populate out-of-sample
          metrics and promotion gate checks.
        </div>
      )}

      {liveOnline && liveRuns.length > 0 && (
        <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)]">
          <div
            tabIndex={0}
            role="region"
            aria-labelledby="live-runs-caption"
            className="pg-table-wrapper"
          >
            <table className="pg-table">
              <caption id="live-runs-caption" className="visually-hidden">
                Saved Rust backtest runs from SQLite
              </caption>
              <thead>
                <tr>
                  <th scope="col">Run ID</th>
                  <th scope="col">Strategy</th>
                  <th scope="col">Symbols</th>
                  <th scope="col">Mode</th>
                  <th scope="col">Gate</th>
                  <th scope="col">Timestamp (UTC)</th>
                </tr>
              </thead>
              <tbody>
                {liveRuns.map((run) => (
                  <tr key={run.id}>
                    <th scope="row" className="font-num text-xs">
                      {run.id}
                    </th>
                    <td>{run.strategy_id}</td>
                    <td>{run.symbols_json}</td>
                    <td>{run.mode}</td>
                    <td>
                      <span
                        className={`inline-flex rounded-full border px-2.5 py-0.5 text-xs font-semibold ${
                          run.demo_approved
                            ? 'border-[var(--safe-border)] bg-[var(--safe-bg)] text-[var(--safe-fg)]'
                            : 'border-[var(--halt-border)] bg-[var(--halt-bg)] text-[var(--halt-fg)]'
                        }`}
                      >
                        {run.demo_approved ? 'Demo approved' : 'Rejected'}
                      </span>
                    </td>
                    <td className="font-num text-xs">{run.created_at_utc.slice(0, 19)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {!liveOnline && (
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
                  <th scope="col">Instruments</th>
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
                    <td data-label="Instruments">{st.pairs}</td>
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
      )}
    </div>
  );
}
