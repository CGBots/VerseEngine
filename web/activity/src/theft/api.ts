import { api } from '../api';

/** Contrat de l'API de vol (`docs/activity/THEFT_SPEC.md`). */
export type TheftTarget = { kind: 'player'; user_id: string } | { kind: 'container'; tool_id: string };

export type TheftPhase = 'waiting' | 'open';

/** Résultat pour le voleur : clés écrites en entier (le test des traductions les cherche). */
export type TheftEnd = 'theft__done' | 'theft__failed' | 'theft__aborted' | 'theft__expired';

export interface TheftState {
  /** Le vol que je mène. */
  mine: { id: string; target_name: string; status: TheftPhase; opens_at: number; closes_at: number } | null;
  /** Vols en cours dans mon lieu (sauf ignorés) ; jamais le nom du voleur. */
  /** `you_are_target` : c'est moi qu'on vole ; « fermer les yeux » vaut alors consentement. */
  alerts: { id: string; target_name: string; status: TheftPhase; opens_at: number; you_are_target?: boolean }[];
  /** Dernier vol fini, pour le voleur. */
  last: { result: TheftEnd; at: number } | null;
  server_time: number;
}

export interface TheftTargets {
  players: { user_id: string; name: string }[];
  containers: { tool_id: string; name: string; protected: boolean }[];
}

export interface LootItem {
  item_id: string;
  name: string;
  amount: number;
  image_url: string | null;
}

export interface LootLine {
  item_id: string;
  amount: number;
}

/** Réglages de vol de l'univers, en plus de ceux de `UniverseSettings` (`/admin/universe/settings`). */
export interface UniverseTheftSettings {
  theft_delay_secs: number;
  /** L'alerte du salon mentionne (ping) la victime au lieu de seulement la nommer. */
  theft_ping_victim?: boolean;
  /** Voyage : délai (s) après une tentative sans chemin. */
  travel_attempt_cooldown_secs?: number;
}

const post = (path: string, body?: unknown) =>
  api<TheftState>(path, { method: 'POST', ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
const id = encodeURIComponent;

export const theftApi = {
  state: () => api<TheftState>('/theft'),
  targets: () => api<TheftTargets>('/theft/targets'),
  start: (target: TheftTarget) => post('/theft/start', { target }),
  oppose: (theftId: string) => api<{ result: string; thief_name: string }>(`/theft/${id(theftId)}/oppose`, { method: 'POST' }),
  ignore: (theftId: string) => post(`/theft/${id(theftId)}/ignore`),
  loot: (theftId: string) => api<{ items: LootItem[] }>(`/theft/${id(theftId)}/loot`),
  take: (theftId: string, items: LootLine[]) => post(`/theft/${id(theftId)}/take`, { items }),
  abort: (theftId: string) => post(`/theft/${id(theftId)}/abort`),
  /** Mode admin : un contenant protégé ne peut pas être visé. */
  setContainerProtected: (toolId: string, isProtected: boolean) =>
    api<{ tool_id: string; protected: boolean }>(`/admin/containers/${id(toolId)}/protected`, { method: 'PUT', body: JSON.stringify({ protected: isProtected }) }),
};

/** Les réglages de vol sont lus et écrits avec ceux du temps (même route) ; `src/api.ts` ne les connaît pas. */
export interface UniverseSettingsBody {
  time_modifier: number;
  time_origin_secs: number;
  /** Climat de la météo, `''` pour aucune. Absent : inchangé. */
  weather_climate?: string;
}
export const universeTheftApi = {
  settings: <T>() => api<T & Partial<UniverseTheftSettings>>('/admin/universe/settings'),
  save: <T>(body: UniverseSettingsBody & Partial<UniverseTheftSettings>) =>
    api<T & Partial<UniverseTheftSettings>>('/admin/universe/settings', { method: 'POST', body: JSON.stringify(body) }),
};
