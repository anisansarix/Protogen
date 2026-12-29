export interface ServerWsEvent {
  topic: string;
  account_id?: string | null;
  timestamp_utc: string;
  payload: unknown;
}

/**
 * Connects to `pg-server` WebSocket event stream (`/api/v1/ws/events`) via same-origin
 * dev proxy or direct `--serve-ui` origin. Automatically reconnects cleanly on close.
 */
export function connectServerEvents(
  onEvent: (event: ServerWsEvent) => void,
): () => void {
  let closedByCaller = false;
  let socket: WebSocket | null = null;
  let retryTimer: number | null = null;

  function open() {
    if (closedByCaller) {
      return;
    }
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = `${proto}//${window.location.host}/api/v1/ws/events`;
    try {
      socket = new WebSocket(url);
    } catch {
      scheduleRetry();
      return;
    }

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
    retryTimer = window.setTimeout(() => {
      retryTimer = null;
      open();
    }, 5000);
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
