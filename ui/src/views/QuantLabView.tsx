import { useState } from 'react';
import { FlaskConical, Play } from 'lucide-react';
import { Alert, AlertDescription } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Checkbox } from '@/components/ui/checkbox';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  Empty,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from '@/components/ui/empty';
import {
  Field,
  FieldDescription,
  FieldGroup,
  FieldLabel,
} from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Spinner } from '@/components/ui/spinner';
import { SemanticBadge } from '@/components/StatusBadge';
import type { LiveBacktestRunDto, LiveQuantRunPayload } from '@/lib/api';
import { formatPctFromFraction } from '@/lib/format';
import type { StrategyValidationRow } from '@/types/domain';

interface QuantLabViewProps {
  strategies: StrategyValidationRow[];
  liveOnline: boolean;
  liveRuns: LiveBacktestRunDto[];
  onRunEvaluation: (payload: LiveQuantRunPayload) => Promise<{ ok: boolean; error?: string }>;
}

const PROFILE_OPTIONS = [
  'fundingpips_zero_25k',
  'lucid_flex_50k_eval',
  'lucid_flex_50k_funded',
  'lucid_pro_50k_eval',
  'lucid_pro_50k_funded',
] as const;

const STRATEGY_OPTIONS = [
  { id: 'donchian_trend', label: 'donchian_trend' },
  { id: 'tsmom_h4', label: 'tsmom_h4' },
  { id: 'asian_sweep', label: 'asian_sweep' },
  { id: 'london_pullback', label: 'london_pullback' },
  { id: 'swing_ema_pullback', label: 'swing_ema_pullback' },
  { id: 'mean_reversion_bb', label: 'mean_reversion_bb' },
  { id: 'london_orb_trend', label: 'london_orb_trend' },
  { id: 'prev_day_breakout', label: 'prev_day_breakout' },
  { id: 'opening_fade_reversion', label: 'opening_fade_reversion' },
  { id: 'ny_momentum', label: 'ny_momentum' },
  { id: 'vol_squeeze_breakout', label: 'vol_squeeze_breakout' },
  { id: 'ny_orb_trend', label: 'ny_orb_trend' },
  { id: 'vwap_prevday_fade', label: 'vwap_prevday_fade' },
  { id: 'gold_ny_pullback', label: 'gold_ny_pullback' },
] as const;

interface ParsedRunSummary {
  validationMode?: string;
  sliceAccountState?: string;
  newsUnfiltered?: boolean;
  baselinePf?: string;
  baselineTrades?: number;
  stressPf?: string;
  maxDdPct?: string;
  gateReasons: string[];
  rawPretty: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

function parseRunSummary(jsonText: string): ParsedRunSummary {
  try {
    const parsed: unknown = JSON.parse(jsonText);
    if (!isRecord(parsed)) {
      return { gateReasons: [], rawPretty: jsonText };
    }
    const base = isRecord(parsed.baseline_metrics) ? parsed.baseline_metrics : null;
    const stress = isRecord(parsed.stress_15x_metrics) ? parsed.stress_15x_metrics : null;
    const gate = isRecord(parsed.promotion_gate) ? parsed.promotion_gate : null;
    const reasonsRaw = gate && Array.isArray(gate.reasons) ? gate.reasons : [];
    const gateReasons = reasonsRaw.filter((r): r is string => typeof r === 'string');
    return {
      validationMode:
        typeof parsed.validation_mode === 'string' ? parsed.validation_mode : undefined,
      sliceAccountState:
        typeof parsed.slice_account_state === 'string' ? parsed.slice_account_state : undefined,
      newsUnfiltered:
        typeof parsed.news_unfiltered === 'boolean' ? parsed.news_unfiltered : undefined,
      baselinePf: base && typeof base.profit_factor === 'string' ? base.profit_factor : undefined,
      baselineTrades:
        base && typeof base.total_trades === 'number' ? base.total_trades : undefined,
      stressPf:
        stress && typeof stress.profit_factor === 'string' ? stress.profit_factor : undefined,
      maxDdPct:
        base && typeof base.max_trailing_dd_pct === 'string'
          ? base.max_trailing_dd_pct
          : undefined,
      gateReasons,
      rawPretty: JSON.stringify(parsed, null, 2),
    };
  } catch {
    return { gateReasons: [], rawPretty: jsonText };
  }
}

export function QuantLabView({
  strategies,
  liveOnline,
  liveRuns,
  onRunEvaluation,
}: QuantLabViewProps) {
  const [strategyId, setStrategyId] = useState('donchian_trend');
  const [firmProfileId, setFirmProfileId] = useState('fundingpips_zero_25k');
  const [symbolsInput, setSymbolsInput] = useState('EURUSD,GBPUSD');
  const [walkForward, setWalkForward] = useState(true);
  const [mcSims, setMcSims] = useState('500');
  const [researchNoHalt, setResearchNoHalt] = useState(false);
  const [running, setRunning] = useState(false);
  const [symbolsError, setSymbolsError] = useState<string | null>(null);
  const [runStatus, setRunStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [selectedRun, setSelectedRun] = useState<LiveBacktestRunDto | null>(null);

  async function handleRun(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault();
    if (!liveOnline || running) {
      return;
    }
    const symbols = symbolsInput
      .split(',')
      .map((s) => s.trim().toUpperCase())
      .filter((s) => s.length > 0);
    if (symbols.length === 0) {
      setSymbolsError('Enter at least one symbol.');
      return;
    }
    setSymbolsError(null);
    const parsedMc = Number.parseInt(mcSims, 10);
    setRunning(true);
    setRunStatus(null);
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
    setRunStatus(
      result.ok
        ? { ok: true, text: 'Run saved.' }
        : { ok: false, text: result.error ?? 'Evaluation failed.' },
    );
  }

  const parsedSelected = selectedRun ? parseRunSummary(selectedRun.result_json) : null;

  return (
    <div className="flex flex-col gap-5">
      <header className="flex flex-wrap items-center justify-between gap-2">
        <h1
          id="main-heading"
          tabIndex={-1}
          className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl"
        >
          Quant Lab
        </h1>
        <SemanticBadge tone="locked">Fixed-param rolling slices</SemanticBadge>
      </header>

      <Card>
        <CardContent>
          <form onSubmit={(e) => void handleRun(e)} className="flex flex-col gap-4">
            <FieldGroup className="grid gap-3 md:grid-cols-2 xl:grid-cols-5">
              <Field>
                <FieldLabel htmlFor="quant-profile">Profile</FieldLabel>
                <Select
                  value={firmProfileId}
                  onValueChange={(next) => {
                    if (next) {
                      setFirmProfileId(next);
                    }
                  }}
                >
                  <SelectTrigger id="quant-profile" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {PROFILE_OPTIONS.map((p) => (
                        <SelectItem key={p} value={p}>
                          {p}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>
              </Field>

              <Field>
                <FieldLabel htmlFor="quant-strategy">Strategy</FieldLabel>
                <Select
                  value={strategyId}
                  onValueChange={(next) => {
                    if (next) {
                      setStrategyId(next);
                    }
                  }}
                >
                  <SelectTrigger id="quant-strategy" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {STRATEGY_OPTIONS.map((s) => (
                        <SelectItem key={s.id} value={s.id}>
                          {s.label}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>
              </Field>

              <Field data-invalid={symbolsError ? true : undefined}>
                <FieldLabel htmlFor="quant-symbols">Symbols</FieldLabel>
                <Input
                  id="quant-symbols"
                  value={symbolsInput}
                  onChange={(e) => {
                    setSymbolsInput(e.target.value);
                    if (symbolsError) {
                      setSymbolsError(null);
                    }
                  }}
                  placeholder="EURUSD,GBPUSD"
                  aria-invalid={symbolsError ? true : undefined}
                />
                {symbolsError && <FieldDescription>{symbolsError}</FieldDescription>}
              </Field>

              <Field>
                <FieldLabel htmlFor="quant-mc">MC sims</FieldLabel>
                <Input
                  id="quant-mc"
                  type="number"
                  min={0}
                  max={5000}
                  value={mcSims}
                  onChange={(e) => setMcSims(e.target.value)}
                  className="font-num"
                />
              </Field>

              <div className="flex items-end">
                <Button
                  type="submit"
                  variant={liveOnline ? 'default' : 'outline'}
                  disabled={!liveOnline || running}
                  className="w-full"
                >
                  {running ? (
                    <Spinner data-icon="inline-start" />
                  ) : (
                    <Play data-icon="inline-start" aria-hidden="true" />
                  )}
                  {running ? 'Running' : liveOnline ? 'Run' : 'Server offline'}
                </Button>
              </div>
            </FieldGroup>

            <div className="flex flex-wrap items-center gap-5">
              <Field orientation="horizontal" className="w-fit">
                <Checkbox
                  id="quant-wf"
                  checked={walkForward}
                  onCheckedChange={(checked) => setWalkForward(checked === true)}
                />
                <FieldLabel htmlFor="quant-wf" className="font-normal">
                  Rolling slices
                </FieldLabel>
              </Field>
              <Field orientation="horizontal" className="w-fit">
                <Checkbox
                  id="quant-research-only"
                  checked={researchNoHalt}
                  onCheckedChange={(checked) => setResearchNoHalt(checked === true)}
                />
                <FieldLabel htmlFor="quant-research-only" className="font-normal">
                  No compliance halt
                </FieldLabel>
              </Field>
            </div>

            {runStatus && (
              <Alert
                role="status"
                variant={runStatus.ok ? 'default' : 'destructive'}
                className={
                  runStatus.ok
                    ? 'border-safe-border bg-safe-surface text-safe'
                    : 'border-destructive-border bg-destructive-surface'
                }
              >
                <AlertDescription className={runStatus.ok ? 'text-safe' : undefined}>
                  {runStatus.text}
                </AlertDescription>
              </Alert>
            )}
          </form>
        </CardContent>
      </Card>

      {liveOnline && liveRuns.length === 0 && (
        <Card className="p-0">
          <Empty className="py-12">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <FlaskConical aria-hidden="true" />
              </EmptyMedia>
              <EmptyTitle>No runs yet</EmptyTitle>
            </EmptyHeader>
          </Empty>
        </Card>
      )}

      {liveOnline && liveRuns.length > 0 && (
        <Card className="p-0">
          <div
            tabIndex={0}
            role="region"
            aria-labelledby="live-runs-caption"
            className="pg-table-wrapper"
          >
            <table className="pg-table">
              <caption id="live-runs-caption" className="visually-hidden">
                Saved backtest runs
              </caption>
              <thead>
                <tr>
                  <th scope="col">Strategy</th>
                  <th scope="col">Symbols</th>
                  <th scope="col">Mode</th>
                  <th scope="col">Gate</th>
                  <th scope="col">Date</th>
                  <th scope="col">Details</th>
                </tr>
              </thead>
              <tbody>
                {liveRuns.map((run) => (
                  <tr key={run.id}>
                    <th scope="row">{run.strategy_id}</th>
                    <td data-label="Symbols" className="font-num text-xs">
                      {run.symbols_json}
                    </td>
                    <td data-label="Mode">{run.mode}</td>
                    <td data-label="Gate">
                      <SemanticBadge tone={run.demo_approved ? 'safe' : 'halt'} dot>
                        {run.demo_approved ? 'Approved' : 'Rejected'}
                      </SemanticBadge>
                    </td>
                    <td data-label="Date" className="font-num text-xs">
                      {run.created_at_utc.slice(0, 10)}
                    </td>
                    <td data-label="Details">
                      <Button size="xs" variant="outline" onClick={() => setSelectedRun(run)}>
                        Inspect
                      </Button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </Card>
      )}

      {!liveOnline && strategies.length === 0 && (
        <Card className="p-0">
          <Empty className="py-12">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <FlaskConical aria-hidden="true" />
              </EmptyMedia>
              <EmptyTitle>No runs loaded</EmptyTitle>
            </EmptyHeader>
          </Empty>
        </Card>
      )}

      {!liveOnline && strategies.length > 0 && (
        <Card className="p-0">
          <div
            tabIndex={0}
            role="region"
            aria-labelledby="quant-caption"
            className="pg-table-wrapper"
          >
            <table className="pg-table">
              <caption id="quant-caption" className="visually-hidden">
                Sample strategies
              </caption>
              <thead>
                <tr>
                  <th scope="col">Strategy</th>
                  <th scope="col">Instruments</th>
                  <th scope="col">Trades</th>
                  <th scope="col">PF</th>
                  <th scope="col">1.5x PF</th>
                  <th scope="col">Max DD</th>
                  <th scope="col">Gate</th>
                </tr>
              </thead>
              <tbody>
                {strategies.map((st) => (
                  <tr key={st.id}>
                    <th scope="row">{st.name}</th>
                    <td data-label="Instruments">{st.pairs}</td>
                    <td data-label="Trades" className="font-num">
                      {st.oosTrades}
                    </td>
                    <td data-label="PF" className="font-num font-semibold">
                      {st.oosPf}
                    </td>
                    <td data-label="1.5x PF" className="font-num">
                      {st.stressPf15x}
                    </td>
                    <td data-label="Max DD" className="font-num">
                      {formatPctFromFraction(st.maxTrailingDdPct, 2)}
                    </td>
                    <td data-label="Gate">
                      <SemanticBadge
                        tone={
                          st.gateStatus === 'demo_approved'
                            ? 'safe'
                            : st.gateStatus === 'research'
                              ? 'caution'
                              : 'halt'
                        }
                        dot
                      >
                        {st.gateStatus === 'demo_approved'
                          ? 'Approved'
                          : st.gateStatus === 'research'
                            ? 'Research'
                            : 'Rejected'}
                      </SemanticBadge>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </Card>
      )}

      <Dialog
        open={selectedRun !== null}
        onOpenChange={(open) => {
          if (!open) {
            setSelectedRun(null);
          }
        }}
      >
        <DialogContent className="sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle className="flex flex-wrap items-center gap-2">
              <span>{selectedRun?.strategy_id}</span>
              {selectedRun && (
                <SemanticBadge tone={selectedRun.demo_approved ? 'safe' : 'halt'} dot>
                  {selectedRun.demo_approved ? 'Approved' : 'Rejected'}
                </SemanticBadge>
              )}
            </DialogTitle>
            <DialogDescription className="font-num">
              {selectedRun?.symbols_json} · {selectedRun?.created_at_utc.slice(0, 19)}Z
            </DialogDescription>
          </DialogHeader>

          {parsedSelected && (
            <div className="flex flex-col gap-3">
              <dl className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                <div className="rounded-lg border bg-muted/35 p-2.5">
                  <dt className="text-[11px] text-muted-foreground">Trades</dt>
                  <dd className="font-num text-sm font-semibold">
                    {parsedSelected.baselineTrades ?? '—'}
                  </dd>
                </div>
                <div className="rounded-lg border bg-muted/35 p-2.5">
                  <dt className="text-[11px] text-muted-foreground">PF</dt>
                  <dd className="font-num text-sm font-semibold">
                    {parsedSelected.baselinePf ?? '—'}
                  </dd>
                </div>
                <div className="rounded-lg border bg-muted/35 p-2.5">
                  <dt className="text-[11px] text-muted-foreground">1.5x PF</dt>
                  <dd className="font-num text-sm font-semibold">
                    {parsedSelected.stressPf ?? '—'}
                  </dd>
                </div>
                <div className="rounded-lg border bg-muted/35 p-2.5">
                  <dt className="text-[11px] text-muted-foreground">Max DD</dt>
                  <dd className="font-num text-sm font-semibold">
                    {parsedSelected.maxDdPct
                      ? formatPctFromFraction(parsedSelected.maxDdPct, 2)
                      : '—'}
                  </dd>
                </div>
              </dl>

              <div className="flex flex-wrap gap-2">
                {parsedSelected.validationMode && (
                  <SemanticBadge tone="locked">{parsedSelected.validationMode}</SemanticBadge>
                )}
                {parsedSelected.newsUnfiltered && (
                  <SemanticBadge tone="caution">news_unfiltered</SemanticBadge>
                )}
              </div>

              {parsedSelected.gateReasons.length > 0 && (
                <ul className="flex flex-col gap-1 rounded-lg border border-destructive-border bg-destructive-surface p-3 text-xs text-destructive">
                  {parsedSelected.gateReasons.map((reason) => (
                    <li key={reason}>{reason}</li>
                  ))}
                </ul>
              )}

              <pre className="max-h-72 overflow-auto rounded-lg border bg-muted/50 p-3 font-num text-[11px] text-foreground">
                {parsedSelected.rawPretty}
              </pre>
            </div>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}
