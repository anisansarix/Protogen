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

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

/**
 * Queries the local loopback `pg-server` health endpoint (via Vite `/api` proxy in dev).
 * Returns `null` cleanly when `pg-server` is not running (offline preview mode).
 */
export async function fetchServerHealth(
  signal?: AbortSignal,
): Promise<ServerHealthSnapshot | null> {
  try {
    const res = await fetch('/api/v1/health', {
      method: 'GET',
      headers: { Accept: 'application/json' },
      signal,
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
  } catch {
    return null;
  }
}

/** Persists a kill-switch audit event in SQLite WAL via `pg-server`. */
export async function postKillSwitch(
  accountId: string,
  engaged: boolean,
  reason: string,
): Promise<boolean> {
  try {
    const res = await fetch(`/api/v1/accounts/${encodeURIComponent(accountId)}/kill-switch`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
      body: JSON.stringify({ engaged, reason }),
    });
    return res.ok;
  } catch {
    return false;
  }
}

/** Writes real `ops/snapshots/daily_brief.{json,md}` files via `pg-server`. */
export async function postExportBrief(): Promise<ExportBriefResult | null> {
  try {
    const res = await fetch('/api/v1/ops/export-brief', {
      method: 'POST',
      headers: { Accept: 'application/json' },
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
