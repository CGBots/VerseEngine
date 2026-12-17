import { api } from '../api';

/** Contrat de l'API des navettes (`docs/activity/SHUTTLE_SPEC.md`, `src/activity/shuttle_api.rs`). */
export type ShuttleKind = 'land' | 'sea' | 'air';
export type LineMode = 'round_trip' | 'loop';

export interface Named {
  id: string;
  name: string;
}

/** Une navette en circulation, telle que le serveur la décrit à `server_time`. */
export interface Vehicle {
  line_id: string;
  line_name: string;
  kind: ShuttleKind;
  /** Course : départ du premier arrêt (secondes, heure serveur). */
  run: number;
  /** À un arrêt, ou sur une route. */
  state: 'stop' | 'road';
  place_id: string | null;
  place_name: string | null;
  arrived_at: number | null;
  departs_at: number | null;
  next_stop_id: string | null;
  next_stop_name: string | null;
  /** Arrivée au prochain arrêt : toutes les routes qui restent. */
  next_stop_at: number | null;
  terminus_name: string;
  road_id: string | null;
  from_id: string | null;
  to_id: string | null;
  entered_at: number | null;
  exits_at: number | null;
  road_km: number | null;
  /** km par heure réelle (animation). */
  real_speed_kmh: number;
  riders: number;
  capacity: number;
}

export interface Departure {
  run: number;
  departs_at: number;
  /** Heure de l'univers `HH:MM`. */
  time: string;
  next_stop_name: string;
}

export interface LineHere {
  id: string;
  name: string;
  kind: ShuttleKind;
  mode: LineMode;
  fare: number;
  capacity: number;
  stops: Named[];
  next: Departure[];
  /** Navettes à quai maintenant. */
  at_stop: Vehicle[];
}

export interface Ride {
  line_id: string;
  line_name: string;
  kind: ShuttleKind;
  fare: number;
  boarded_at_name: string;
  vehicle: Vehicle | null;
  can_alight: boolean;
}

export interface PlayerShuttles {
  place_id: string | null;
  currency: string | null;
  ride: Ride | null;
  here: LineHere[];
  vehicles: Vehicle[];
  /** Prochain arrêt ou départ : relire à cet instant. */
  refresh_at: number | null;
  time_running: boolean;
  server_time: number;
}

export interface AdminLine {
  id: string;
  name: string;
  kind: ShuttleKind;
  mode: LineMode;
  stops: Named[];
  roads: string[];
  departures: number[];
  departure_times: string[];
  dwell_minutes: number;
  speed_kmh: number;
  capacity: number;
  fare: number;
  /** Trajet calculé sans les routes secrètes. */
  avoid_secret: boolean;
  enabled: boolean;
  /** Ligne coupée (route supprimée) : clé de l'erreur. */
  broken: string | null;
  duration_minutes: number | null;
  riders: number;
}

export interface AdminShuttles {
  lines: AdminLine[];
  places: Named[];
  currency: string | null;
  vehicles: Vehicle[];
  refresh_at: number | null;
  time_running: boolean;
  server_time: number;
}

/** Ligne envoyée à la création ou à la modification. */
export interface LineBody {
  name: string;
  kind: ShuttleKind;
  mode: LineMode;
  stops: string[];
  departures: string[];
  dwell_minutes: number;
  speed_kmh: number;
  capacity: number;
  fare: number;
  /** Trajet calculé sans les routes secrètes. */
  avoid_secret: boolean;
  enabled: boolean;
}

export interface PlayerResult {
  result: string;
  view: PlayerShuttles;
}

export interface AdminResult {
  result: string;
  evicted: number;
  view: AdminShuttles;
}

const send = <T>(method: string, path: string, body?: unknown) =>
  api<T>(path, { method, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
const id = encodeURIComponent;

export const shuttleApi = {
  state: () => api<PlayerShuttles>('/shuttles'),
  board: (lineId: string, run: number | null) => send<PlayerResult>('POST', `/shuttles/${id(lineId)}/board`, run == null ? {} : { run }),
  alight: () => send<PlayerResult>('POST', '/shuttles/alight'),
};

export const shuttleAdminApi = {
  view: () => api<AdminShuttles>('/admin/shuttles'),
  create: (body: LineBody) => send<AdminResult>('POST', '/admin/shuttles', body),
  update: (lineId: string, body: LineBody) => send<AdminResult>('PUT', `/admin/shuttles/${id(lineId)}`, body),
  remove: (lineId: string) => send<AdminResult>('DELETE', `/admin/shuttles/${id(lineId)}`),
};
