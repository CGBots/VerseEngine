import { api } from '../api';

/** Période des indicateurs tirés du journal (`dashboard::logic::Period`). */
export type DashboardPeriod = '24h' | '7d' | '30d' | 'all';

export interface DashboardHolder { name: string; amount: number }
export interface DashboardTradedItem {
  name: string;
  quantity: number;
  operations: number;
  sources: { trade: number; buy: number; sell: number; theft: number };
}
export interface DashboardPlace { name: string; arrivals: number; travellers: number }
export interface DashboardExplorer { name: string; discovered: number; percent: number; completed: boolean }

/** Réponse de `GET /api/admin/dashboard` (`docs/activity/DASHBOARD_SPEC.md`). */
export interface Dashboard {
  period: DashboardPeriod;
  generated_at: number;
  since: number | null;
  retention_days: number;
  currency: { name: string; total: number; in_characters: number; in_containers: number; holders: DashboardHolder[] } | null;
  traded: DashboardTradedItem[];
  activity: { active: number; characters: number; percent: number; top: { name: string; operations: number }[] };
  places: DashboardPlace[];
  exploration: {
    percent: number;
    places: number;
    discoverable: number;
    discovered: number;
    secret_roads: number;
    secret_found: number;
    players: DashboardExplorer[];
  };
}

export const dashboardApi = {
  get: (period: DashboardPeriod) => api<Dashboard>(`/admin/dashboard?period=${encodeURIComponent(period)}`),
};

/** Largeur d'une barre (0–100 %) relative au plus grand de la liste ; une valeur non nulle
 *  reste visible (2 % au moins). */
export function barWidth(value: number, max: number): number {
  if (!(max > 0) || !(value > 0)) return 0;
  return Math.max(2, Math.min(100, Math.round((value / max) * 1000) / 10));
}

/** Plus grande valeur d'une liste (0 si vide). */
export function maxOf<T>(rows: T[], value: (r: T) => number): number {
  return rows.reduce((m, r) => Math.max(m, value(r)), 0);
}

/** Pourcentage affiché : `33,3`, `100` (pas de décimale inutile), au format de la langue. */
export function formatPercent(p: number, locale: string): string {
  return new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(p);
}

/** Sources d'un objet échangé (clé de traduction, quantité), sans les sources vides. */
export function tradedSources(i: DashboardTradedItem): [string, number][] {
  const all: [string, number][] = [
    ['activity_ui__dashboard_source_trade', i.sources.trade],
    ['activity_ui__dashboard_source_buy', i.sources.buy],
    ['activity_ui__dashboard_source_sell', i.sources.sell],
    ['activity_ui__dashboard_source_theft', i.sources.theft],
  ];
  return all.filter(([, n]) => n > 0);
}
