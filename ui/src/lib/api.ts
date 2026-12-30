import type {
  BrokerKind,
  CorrelationGroup,
  DailyLossKind,
  DrawdownMode,
} from '../types/domain';

export interface ServerHealthSnapshot {
  service: string;
  version: string;
  dbMode: string;
  bridgeStatus: string;
  newsStatus: string;
}

export interface ExportBriefResult {
  jsonPath: string;
  mdPath: string;
  generatedAtUtc: string;
}

export interface LiveComplianceDto {
  account_id: string;
  account_name: string;
  reset_timezone: string;
  status: string;
  can_open_new_entry: boolean;
  risk_multiplier: string;
  kill_switch_active: boolean;
  kill_switch_reason: string;
  initial_balance: string;
  sod_equity: string;
  current_equity: string;
  high_water_mark: string;
  trailing_floor_usd: string;
  trailing_locked: boolean;
  daily_loss_used_usd: string;
  daily_loss_room_usd: string;
  overall_dd_used_pct: string;
  overall_dd_room_usd: string;
  best_day_share_pct: string;
  daily_profit_locked: boolean;
  qualifying_days: number;
  required_qualifying_days: number;
  min_day_profit_usd: string;
  net_exposure: Record<string, string>;
  block_reasons: string[];

  // Optional Wave 5A Lucid Futures fields (all backward-compatible)
  drawdown_mode?: DrawdownMode;
  daily_loss_kind?: DailyLossKind;
  active_daily_loss_limit_usd?: string;
  soft_dll_tripped?: boolean;
  eod_balance_hwm?: string;
  mll_locked_at_usd?: string | null;
  scaling_cap_micros?: number | null;
  micro_equivalent_used?: number;
  in_entry_halt_window?: boolean;
  in_force_flat_window?: boolean;
  seconds_until_flat_cutoff?: number | null;
  consistency_enabled?: boolean;
  lifetime_best_day_share_pct?: string;
  payout_buffer_met?: boolean;
  withdrawable_payout_usd?: string;
  payout_count?: number;
  eval_passed?: boolean;
  microscalp_profit_share_pct?: string;
  microscalp_halt_latched?: boolean;
  days_until_inactivity_deletion?: number | null;
  broker_kind?: BrokerKind;
  correlation_group?: CorrelationGroup;
  anti_hedging_blocked_groups?: CorrelationGroup[];
}

export interface LiveAuditEventDto {
  id: number;
  account_id: string | null;
  event_type: string;
  detail: string;
  created_at_utc: string;
}

export interface LiveBacktestRunDto {
  id: string;
  strategy_id: string;
  symbols_json: string;
  mode: string;
  demo_approved: boolean;
  result_json: string;
  created_at_utc: string;
}

export interface LiveQuantRunPayload {
  strategy_id: string;
  symbols: string[];
  firm_profile_id?: string;
  server_tz: string;
  walk_forward: boolean;
  mc_sims: number | null;
  research_no_halt: boolean;
}

export interface LiveAccountDto {
  id: string;
  name: string;
  firm: string;
  program_type: string;
  firm_profile_id: string;
  execution_mode: string;
  mt5_login: number;
  mt5_server: string;
  reset_timezone: string;
  initial_balance: string;
  broker_kind: string;
  account_phase: string;
}

export interface LiveAttributionRowDto {
  bucket: string;
  trades: number;
  win_rate: string;
  profit_factor: string;
  net_pnl_usd: string;
  avg_r: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

async function getEnvelopeData<T>(url: string, signal?: AbortSignal): Promise<T | null> {
  try {
    const res = await fetch(url, {
      method: 'GET',
      headers: { Accept: 'application/json' },
      signal,
    });
    if (!res.ok) {
      return null;
    }
    const raw: unknown = await res.json();
    if (!isRecord(raw) || raw.ok !== true || !('data' in raw)) {
      return null;
    }
    return raw.data as T;
  } catch {
    return null;
  }
}

export async function fetchServerHealth(
  signal?: AbortSignal,
): Promise<ServerHealthSnapshot | null> {
  const d = await getEnvelopeData<Record<string, unknown>>('/api/v1/health', signal);
  if (
    !d ||
    typeof d.service !== 'string' ||
    typeof d.version !== 'string' ||
    typeof d.db_mode !== 'string' ||
    typeof d.bridge_status !== 'string' ||
    typeof d.news_status !== 'string'
  ) {
    return null;
  }
  return {
    service: d.service,
    version: d.version,
    dbMode: d.db_mode,
    bridgeStatus: d.bridge_status,
    newsStatus: d.news_status,
  };
}

export async function fetchLiveAccounts(
  signal?: AbortSignal,
): Promise<LiveAccountDto[] | null> {
  return getEnvelopeData<LiveAccountDto[]>('/api/v1/accounts', signal);
}

export async function fetchLiveCompliance(
  accountId: string,
  signal?: AbortSignal,
): Promise<LiveComplianceDto | null> {
  return getEnvelopeData<LiveComplianceDto>(
    `/api/v1/accounts/${encodeURIComponent(accountId)}/compliance`,
    signal,
  );
}

export async function fetchAuditLog(
  limit = 40,
  signal?: AbortSignal,
): Promise<LiveAuditEventDto[] | null> {
  return getEnvelopeData<LiveAuditEventDto[]>(`/api/v1/ops/audit?limit=${limit}`, signal);
}

export async function fetchQuantRuns(signal?: AbortSignal): Promise<LiveBacktestRunDto[] | null> {
  return getEnvelopeData<LiveBacktestRunDto[]>('/api/v1/quant/runs', signal);
}

export async function fetchAttribution(
  groupBy: 'pair' | 'session' | 'strategy' | 'dow',
  days = 30,
  signal?: AbortSignal,
): Promise<LiveAttributionRowDto[] | null> {
  return getEnvelopeData<LiveAttributionRowDto[]>(
    `/api/v1/attribution?days=${days}&group_by=${encodeURIComponent(groupBy)}`,
    signal,
  );
}

function getAuthHeaders(): Record<string, string> {
  try {
    const stored =
      typeof window !== 'undefined' ? window.localStorage.getItem('protogen_api_token') : null;
    const token = (stored ?? '').trim();
    return token ? { 'X-ProtoGen-Token': token } : {};
  } catch {
    return {};
  }
}

export async function postQuantRun(payload: LiveQuantRunPayload): Promise<{
  ok: boolean;
  error?: string;
}> {
  try {
    const res = await fetch('/api/v1/quant/run', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        ...getAuthHeaders(),
      },
      body: JSON.stringify(payload),
    });
    if (res.ok) {
      return { ok: true };
    }
    const raw: unknown = await res.json();
    const err =
      isRecord(raw) && typeof raw.error === 'string' ? raw.error : `HTTP ${res.status}`;
    return { ok: false, error: err };
  } catch {
    return { ok: false, error: 'pg-server offline' };
  }
}

export async function postKillSwitch(
  accountId: string,
  engaged: boolean,
  reason: string,
): Promise<boolean> {
  try {
    const res = await fetch(`/api/v1/accounts/${encodeURIComponent(accountId)}/kill-switch`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        ...getAuthHeaders(),
      },
      body: JSON.stringify({ engaged, reason }),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function putNewsConfirmedEmpty(): Promise<boolean> {
  try {
    const res = await fetch('/api/v1/news', {
      method: 'PUT',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        ...getAuthHeaders(),
      },
      body: JSON.stringify({ source: 'operator_manual', events: [] }),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function postExportBrief(): Promise<ExportBriefResult | null> {
  try {
    const res = await fetch('/api/v1/ops/export-brief', {
      method: 'POST',
      headers: { Accept: 'application/json', ...getAuthHeaders() },
    });
    if (!res.ok) {
      return null;
    }
    const raw: unknown = await res.json();
    if (!isRecord(raw) || raw.ok !== true || !isRecord(raw.data)) {
      return null;
    }
    const d = raw.data;
    if (
      typeof d.json_path !== 'string' ||
      typeof d.md_path !== 'string' ||
      typeof d.generated_at_utc !== 'string'
    ) {
      return null;
    }
    return {
      jsonPath: d.json_path,
      mdPath: d.md_path,
      generatedAtUtc: d.generated_at_utc,
    };
  } catch {
    return null;
  }
}
