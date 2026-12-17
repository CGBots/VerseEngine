/** Évènements poussés par le serveur (`/api/ws`) : ils disent quoi relire. */
export type ServerEvent =
  | 'travel_updated'
  | 'character_updated'
  | 'map_updated'
  | 'servers_updated'
  | 'inventory_updated'
  | 'craft_updated'
  | 'farm_updated'
  | 'trade_updated'
  | 'theft_updated'
  | 'music_updated'
  | 'universe_updated'
  | 'shop_updated'
  | 'shuttle_updated'
  | 'property_updated'
  | 'access_updated'
  | 'presence_updated'
  | 'character_requests_updated'
  | 'bans_updated'
  | 'resync';

const KNOWN: readonly string[] = [
  'travel_updated',
  'character_updated',
  'map_updated',
  'servers_updated',
  'inventory_updated',
  'craft_updated',
  'farm_updated',
  'trade_updated',
  'theft_updated',
  'music_updated',
  'universe_updated',
  'shop_updated',
  'shuttle_updated',
  'property_updated',
  'access_updated',
  'presence_updated',
  'character_requests_updated',
  'bans_updated',
  'resync',
];

/** Délai avant la n-ième tentative de reconnexion : 1, 2, 4… plafonné à 30 s. */
export function backoffMs(attempt: number): number {
  return Math.min(30_000, 1000 * 2 ** Math.max(0, attempt));
}

/**
 * Regroupe les évènements reçus pendant `delayMs` et ne transmet chaque type qu'une fois.
 * Un import crée des centaines de lieux et de routes : sans ce regroupement, chaque évènement
 * relisait la carte et le voyage, et la limite de débit de l'API refusait tout (429), suivi de
 * l'import compris. `resync` couvre tous les autres types.
 */
export function coalesce(onEvents: (events: ServerEvent[]) => void, delayMs = 400): { push: (e: ServerEvent) => void; cancel: () => void } {
  let pending = new Set<ServerEvent>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  return {
    push: (e) => {
      pending.add(e);
      if (timer !== undefined) return;
      timer = setTimeout(() => {
        timer = undefined;
        const batch = pending.has('resync') ? (['resync'] as ServerEvent[]) : [...pending];
        pending = new Set();
        onEvents(batch);
      }, delayMs);
    },
    cancel: () => {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
      pending = new Set();
    },
  };
}

/** Sans message du serveur (battement toutes les 25 s) pendant ce délai, la connexion est morte. */
const SILENCE_MS = 60_000;
/** Délai d'ouverture : au-delà, la tentative est abandonnée. */
const OPEN_TIMEOUT_MS = 10_000;

/**
 * WebSocket authentifiée par premier message (le jeton n'apparaît pas dans l'URL). Se reconnecte
 * avec back-off et émet `resync` à chaque reconnexion, pour tout relire. `onRefused` : le serveur
 * ne connaît plus la session (redémarrage) ; `onStatus` : connexion établie ou perdue.
 */
export function connectRealtime(
  getToken: () => string | null,
  onEvent: (e: ServerEvent) => void,
  { onRefused, onStatus }: { onRefused?: () => Promise<boolean>; onStatus?: (up: boolean) => void } = {},
): () => void {
  let socket: WebSocket | null = null;
  let attempt = 0;
  let stopped = false;
  let timer: number | undefined;

  const open = () => {
    const token = getToken();
    if (stopped || !token) return;
    const url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/ws`;
    let refused = false;
    const ws = new WebSocket(url);
    socket = ws;
    // Le relais de Discord peut laisser une connexion ouverte sans jamais répondre.
    let watchdog = window.setTimeout(() => ws.close(), OPEN_TIMEOUT_MS);
    socket.onopen = () => socket?.send(JSON.stringify({ type: 'auth', token }));
    socket.onmessage = (msg) => {
      window.clearTimeout(watchdog);
      watchdog = window.setTimeout(() => ws.close(), SILENCE_MS);
      try {
        const data = JSON.parse(String(msg.data)) as { type?: string };
        if (data.type === 'hello') {
          if (attempt > 0) onEvent('resync');
          attempt = 0;
          onStatus?.(true);
        } else if (data.type === 'error') {
          refused = true;
        } else if (data.type && KNOWN.includes(data.type)) {
          onEvent(data.type as ServerEvent);
        }
      } catch {
        /* message ignoré */
      }
    };
    socket.onclose = () => {
      window.clearTimeout(watchdog);
      if (stopped) return;
      onStatus?.(false);
      const again = (delay: number) => {
        if (stopped) return;
        timer = window.setTimeout(open, delay);
        attempt += 1;
      };
      if (refused && onRefused) void onRefused().then((ok) => again(ok ? 0 : backoffMs(attempt)));
      else again(backoffMs(attempt));
    };
  };

  open();
  return () => {
    stopped = true;
    window.clearTimeout(timer);
    socket?.close();
  };
}
