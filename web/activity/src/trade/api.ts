import { api } from '../api';

/** Contrat de l'API d'échange (`docs/activity/TRADE_SPEC.md`). */
export interface TradeItem {
  item_id: string;
  name: string;
  amount: number;
  image_url: string | null;
}

export interface TradeSide {
  user_id: string;
  /** Nom du personnage. */
  name: string;
  validated: boolean;
  items: TradeItem[];
  /** Propriétés offertes (`docs/activity/PROPERTY_SPEC.md`). */
  properties?: { property_id: string; name: string; place_id: string }[];
}

export interface TradeView {
  id: string;
  status: 'pending' | 'open';
  i_am_initiator: boolean;
  version: number;
  me: TradeSide;
  partner: TradeSide;
  /** pending : fin de la proposition ; open : fin d'inactivité. */
  expires_at: number | null;
}

export type TradeEnd = 'done' | 'cancelled' | 'declined' | 'expired';

export interface TradeInvitation {
  trade_id: string;
  from: { user_id: string; name: string };
}

export interface TradeState {
  /** Échange actif (pending ou open) du joueur. */
  trade: TradeView | null;
  /** Propositions reçues, en attente de réponse. */
  invitations: TradeInvitation[];
  /** Dernier échange fini (moins de 60 s), pour l'afficher. */
  last: { id: string; status: TradeEnd; at: number } | null;
  server_time: number;
}

/** Ligne d'une offre envoyée au serveur. */
export interface OfferLine {
  item_id: string;
  amount: number;
}

const post = (path: string, body?: unknown) =>
  api<TradeState>(path, { method: 'POST', ...(body === undefined ? {} : { body: JSON.stringify(body) }) });

export const tradeApi = {
  state: () => api<TradeState>('/trade'),
  propose: (userId: string) => post('/trade/propose', { user_id: userId }),
  accept: (id: string) => post(`/trade/${encodeURIComponent(id)}/accept`),
  decline: (id: string) => post(`/trade/${encodeURIComponent(id)}/decline`),
  cancel: (id: string) => post(`/trade/${encodeURIComponent(id)}/cancel`),
  offer: (id: string, items: OfferLine[], version: number) =>
    api<TradeState>(`/trade/${encodeURIComponent(id)}/offer`, { method: 'PUT', body: JSON.stringify({ items, version }) }),
  validate: (id: string, version: number) => post(`/trade/${encodeURIComponent(id)}/validate`, { version }),
};
