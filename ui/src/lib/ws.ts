export type WsConnectionState = 'connected' | 'reconnecting' | 'offline';

export interface ServerWsEvent {
  topic: string;
  account_id?: string | null;
  timestamp_utc: string;
  payload: unknown;
}

/**
 * Connects to `pg-server` WebSocket event stream (`/api/v1/ws/events`) via same-origin
 * dev proxy or direct `--serve-ui` origin. Automatically reconnects with exponential backoff.
 */
export function connectServerEvents(
  onEvent: (event: ServerWsEvent) => void,
  onStatus?: (status: WsConnectionState) => void,
): () => void {
  let closedByCaller = false;
  let socket: WebSocket | null = null;
  let retryTimer: number | null = null;
  let attempt = 0;

  function open() {
    if (closedByCaller) {
      return;
    }
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = `${proto}//${window.location.host}/api/v1/ws/events`;
    try {
      socket = new WebSocket(url);
    } catch {
      onStatus?.('offline');
      scheduleRetry();
      return;
    }

    socket.onopen = () => {
      attempt = 0;
      onStatus?.('connected');
    };

    socket.onmessage = (msg) => {
      try {
        const parsed: unknown = JSON.parse(String(msg.data));
        if (
          typeof parsed === 'object' &&
          parsed !== null &&
          'topic' in parsed &&
          typeof (parsed as { topic: unknown }).topic === 'string'
        ) {
          onEvent(parsed as ServerWsEvent);
        }
      } catch {
        // Ignore malformed event frames safely.
      }
    };

    socket.onclose = () => {
      if (!closedByCaller) {
        onStatus?.('reconnecting');
        scheduleRetry();
      }
    };

    socket.onerror = () => {
      socket?.close();
    };
  }

  function scheduleRetry() {
    if (retryTimer !== null || closedByCaller) {
      return;
    }
    const delayMs = Math.min(30_000, 1500 * Math.pow(2, attempt));
    attempt = Math.min(attempt + 1, 6);
    retryTimer = window.setTimeout(() => {
      retryTimer = null;
      open();
    }, delayMs);
  }

  open();

  return () => {
    closedByCaller = true;
    if (retryTimer !== null) {
      window.clearTimeout(retryTimer);
    }
    socket?.close();
  };
}
