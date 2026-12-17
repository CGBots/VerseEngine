import { api } from '../api';

/** Contrat de l'API « Pendant votre absence » (`docs/activity/AWAY_SPEC.md`). */
export interface ItemLine {
  name: string;
  amount: number;
}

/** Noms distincts, tronqués côté serveur (`more` : combien de plus). */
export interface Names {
  names: string[];
  more: number;
}

export type AwayGroup =
  | { kind: 'arrivals'; count: number; places: Names }
  | { kind: 'teleported'; count: number; places: Names }
  | { kind: 'group_joined'; count: number; names: Names }
  | { kind: 'group_left'; count: number; names: Names }
  | { kind: 'group_invites'; count: number; names: Names }
  | { kind: 'craft_done'; count: number; items: ItemLine[] }
  | { kind: 'farm_done'; count: number; items: ItemLine[] }
  | { kind: 'trades_done'; count: number; partners: Names; received: ItemLine[]; given: ItemLine[] }
  | { kind: 'trade_proposals'; count: number; names: Names }
  | { kind: 'shop_bought'; count: number; items: ItemLine[]; paid: ItemLine[] }
  | { kind: 'shop_sold'; count: number; items: ItemLine[]; earned: ItemLine[] }
  | { kind: 'thefts_suffered'; count: number; places: Names; items: ItemLine[] }
  | { kind: 'thefts_stopped'; count: number; names: Names }
  | { kind: 'thefts_done'; count: number; targets: Names; items: ItemLine[] }
  | { kind: 'thefts_failed'; stopped: number; expired: number };

export interface AwaySummary {
  away: boolean;
  since: number | null;
  until: number | null;
  truncated: boolean;
  groups: AwayGroup[];
  server_time: number;
}

export const awayApi = {
  get: () => api<AwaySummary>('/me/away'),
  seen: (until: number) => api<{ ok: boolean }>('/me/away/seen', { method: 'POST', body: JSON.stringify({ until }) }),
};
