import type { MapView } from '../api';
import { roadPath, type PlayerMotion } from '../map/geometry';
import type { AdminLine, LineBody, LineMode, ShuttleKind, Vehicle } from './api';

/** Icône d'une navette selon son type. */
export const KIND_ICON: Record<ShuttleKind, string> = { land: '🚌', sea: '⛴️', air: '🛩️' };

/** Bornes du serveur (`src/shuttle/logic.rs`). */
export const MAX_NAME = 50;
export const MAX_STOPS = 30;
export const MAX_DEPARTURES = 48;

/** Heure de l'univers `HH:MM`, `HHhMM`, `HHh` ou `HH` → minutes de la journée (comme le serveur). */
export function parseTime(raw: string): number | null {
  const s = raw.trim().toLowerCase();
  const m = /^(\d{1,2})(?:[:h](\d{0,2}))?$/.exec(s);
  if (!m) return null;
  const h = Number(m[1]);
  const min = m[2] ? Number(m[2]) : 0;
  return h < 24 && min < 60 ? h * 60 + min : null;
}

export function formatTime(minutes: number): string {
  const h = Math.floor(minutes / 60) % 24;
  return `${String(h).padStart(2, '0')}:${String(minutes % 60).padStart(2, '0')}`;
}

/** Heures séparées par des virgules ou des espaces : triées, sans doublon ; `null` si une est illisible. */
export function parseDepartures(raw: string): number[] | null {
  const parts = raw.split(/[,; ]+/).map((p) => p.trim()).filter(Boolean);
  const out: number[] = [];
  for (const p of parts) {
    const m = parseTime(p);
    if (m == null) return null;
    out.push(m);
  }
  return [...new Set(out)].sort((a, b) => a - b);
}

/** Saisie de la fenêtre d'administration (textes des champs). */
export interface LineForm {
  name: string;
  kind: ShuttleKind;
  mode: LineMode;
  stops: string[];
  departures: string;
  dwell: string;
  speed: string;
  capacity: string;
  fare: string;
  avoidSecret: boolean;
  enabled: boolean;
}

export function emptyForm(): LineForm {
  return { name: '', kind: 'land', mode: 'round_trip', stops: [], departures: '08:00', dwell: '5', speed: '30', capacity: '10', fare: '0', avoidSecret: false, enabled: true };
}

export function formOf(line: AdminLine): LineForm {
  return {
    name: line.name,
    kind: line.kind,
    mode: line.mode,
    stops: line.stops.map((s) => s.id),
    departures: line.departure_times.join(', '),
    dwell: String(line.dwell_minutes),
    speed: String(line.speed_kmh),
    capacity: String(line.capacity),
    fare: String(line.fare),
    avoidSecret: line.avoid_secret,
    enabled: line.enabled,
  };
}

const int = (s: string): number | null => (/^\d+$/.test(s.trim()) ? Number(s.trim()) : null);

/** Première erreur de la saisie (clé Fluent), ou `null`. Le serveur revérifie tout. */
export function formError(f: LineForm, hasCurrency: boolean): string | null {
  const name = f.name.trim();
  if (!name || [...name].length > MAX_NAME) return 'shuttle__invalid_name';
  if (f.stops.length < 2 || f.stops.length > MAX_STOPS) return 'shuttle__invalid_stops';
  if (f.stops.some((s, i) => i > 0 && f.stops[i - 1] === s) || (f.mode === 'loop' && f.stops[0] === f.stops[f.stops.length - 1])) return 'shuttle__repeated_stop';
  const deps = parseDepartures(f.departures);
  if (deps == null) return 'shuttle__invalid_time';
  if (deps.length === 0 || deps.length > MAX_DEPARTURES) return 'shuttle__invalid_departures';
  const dwell = int(f.dwell);
  if (dwell == null || dwell < 1 || dwell > 1440) return 'shuttle__invalid_dwell';
  const speed = Number(f.speed.replace(',', '.'));
  if (!f.speed.trim() || !Number.isFinite(speed) || speed <= 0 || speed > 100_000) return 'shuttle__invalid_speed';
  const capacity = int(f.capacity);
  if (capacity == null || capacity < 1 || capacity > 1000) return 'shuttle__invalid_capacity';
  const fare = int(f.fare);
  if (fare == null || fare > 1_000_000_000) return 'shuttle__invalid_fare';
  if (fare > 0 && !hasCurrency) return 'shuttle__no_currency';
  return null;
}

/** Saisie valide → corps de la requête. */
export function bodyOf(f: LineForm): LineBody {
  return {
    name: f.name.trim(),
    kind: f.kind,
    mode: f.mode,
    stops: f.stops,
    departures: (parseDepartures(f.departures) ?? []).map(formatTime),
    dwell_minutes: Number(f.dwell),
    speed_kmh: Number(f.speed.replace(',', '.')),
    capacity: Number(f.capacity),
    fare: Number(f.fare),
    avoid_secret: f.avoidSecret,
    enabled: f.enabled,
  };
}

/** Déplace l'arrêt `i` d'un cran (`-1` : plus tôt, `1` : plus tard). */
export function moveStop(stops: string[], i: number, by: -1 | 1): string[] {
  const j = i + by;
  if (i < 0 || i >= stops.length || j < 0 || j >= stops.length) return stops;
  const out = [...stops];
  [out[i], out[j]] = [out[j], out[i]];
  return out;
}

/** Séquence d'une course (aller-retour : `A B C B A`, boucle : `A B C A`). */
export function sequence<T>(stops: T[], mode: LineMode): T[] {
  if (stops.length === 0) return [];
  return mode === 'loop' ? [...stops, stops[0]] : [...stops, ...stops.slice(0, -1).reverse()];
}

/** Clé d'une navette (une course d'une ligne). */
export const vehicleKey = (v: Vehicle) => `${v.line_id}:${v.run}`;

/** Fraction (0–1) de la route parcourue à `now`. */
export function roadFraction(v: Vehicle, now: number): number {
  if (v.entered_at == null || v.exits_at == null || v.exits_at <= v.entered_at) return 1;
  return Math.min(1, Math.max(0, (now - v.entered_at) / (v.exits_at - v.entered_at)));
}

/**
 * Mouvement d'une navette sur la carte, comme celui d'un groupe : à un arrêt, sur le lieu ; sur une
 * route, le long de son tracé, extrapolé à sa vitesse. `null` si un lieu manque sur la carte
 * (brouillard, carte pas encore relue).
 */
export function vehicleMotion(map: MapView, v: Vehicle, serverTime: number): PlayerMotion | null {
  if (v.state === 'stop') {
    const p = map.places.find((x) => x.id === v.place_id);
    return p ? { kind: 'place', at: { x: p.x, y: p.y } } : null;
  }
  const from = map.places.find((x) => x.id === v.from_id);
  const to = map.places.find((x) => x.id === v.to_id);
  if (!from || !to || v.road_km == null) return null;
  return {
    kind: 'road',
    from: { x: from.x, y: from.y },
    to: { x: to.x, y: to.y },
    path: roadPath(map, from.id, to.id),
    traveledKm: roadFraction(v, serverTime) * v.road_km,
    roadKm: v.road_km,
    speedKmh: v.real_speed_kmh,
    refTime: serverTime,
    moving: true,
  };
}

/** Délai (ms) avant de relire les navettes : au prochain arrêt ou départ, entre 2 s et 5 min. */
export function refreshDelayMs(refreshAt: number | null, serverTime: number): number {
  if (refreshAt == null) return 300_000;
  return Math.min(300_000, Math.max(2_000, (refreshAt - serverTime) * 1000 + 500));
}

/** Durée (s) du trajet depuis le quai jusqu'au prochain arrêt, sans l'attente à quai. */
export const tripSeconds = (v: Vehicle) => (v.next_stop_at != null && v.departs_at != null ? Math.max(0, v.next_stop_at - v.departs_at) : null);

/** Places libres. */
export const freeSeats = (v: Vehicle) => Math.max(0, v.capacity - v.riders);
