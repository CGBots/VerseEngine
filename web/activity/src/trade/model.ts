import type { InventoryView, TravelState } from '../api';
import type { OfferLine, TradeEnd, TradeState, TradeView } from './api';

/** Lignes d'offre maximum (règle du serveur). */
export const MAX_OFFER_LINES = 20;

/** Offre en cours d'édition : quantité par objet (les objets à 0 sont absents). */
export type Draft = Record<string, number>;

export interface Owned {
  item_id: string;
  name: string;
  quantity: number;
}

/** Possessions du joueur, une ligne par objet (l'inventaire peut en avoir plusieurs), triées par nom. */
export function ownedItems(inventory: InventoryView | null): Owned[] {
  const byId = new Map<string, Owned>();
  for (const i of inventory?.items ?? []) {
    if (i.quantity < 1) continue;
    const cur = byId.get(i.item_id);
    if (cur) cur.quantity += i.quantity;
    else byId.set(i.item_id, { item_id: i.item_id, name: i.name, quantity: i.quantity });
  }
  return [...byId.values()].sort((a, b) => a.name.localeCompare(b.name));
}

/** Brouillon repris de l'offre enregistrée côté serveur. */
export function draftOf(items: { item_id: string; amount: number }[]): Draft {
  const d: Draft = {};
  for (const i of items) if (i.amount > 0) d[i.item_id] = i.amount;
  return d;
}

/** Quantité de l'objet dans le brouillon, bornée à ce qu'on possède (entier ≥ 0). Refuse une 21e ligne. */
export function setAmount(draft: Draft, itemId: string, amount: number, owned: number): Draft {
  const value = Number.isFinite(amount) ? Math.min(Math.max(0, Math.floor(owned)), Math.max(0, Math.floor(amount))) : 0;
  const next = { ...draft };
  if (value < 1) {
    delete next[itemId];
    return next;
  }
  if (!(itemId in next) && Object.keys(next).length >= MAX_OFFER_LINES) return draft;
  next[itemId] = value;
  return next;
}

/** Lignes envoyées au serveur (ordre stable). */
export function draftLines(draft: Draft): OfferLine[] {
  return Object.keys(draft)
    .sort()
    .map((item_id) => ({ item_id, amount: draft[item_id] }));
}

/** Le brouillon diffère-t-il de l'offre enregistrée ? Le serveur annule les validations à chaque envoi. */
export function isDirty(draft: Draft, saved: { item_id: string; amount: number }[]): boolean {
  const a = draftLines(draft);
  const b = draftLines(draftOf(saved));
  return a.length !== b.length || a.some((l, i) => l.item_id !== b[i].item_id || l.amount !== b[i].amount);
}

/** Brouillon ramené à ce qu'on possède encore (l'inventaire a pu changer). */
export function clampDraft(draft: Draft, owned: Owned[]): Draft {
  const have = new Map(owned.map((o) => [o.item_id, o.quantity]));
  let next = draft;
  for (const [id, amount] of Object.entries(draft)) {
    const max = have.get(id) ?? 0;
    if (amount > max) next = setAmount(next, id, max, max);
  }
  return next;
}

/** « Valider » est permis : échange ouvert, offre envoyée (pas de brouillon en attente), pas vide
 *  des deux côtés, pas déjà validé. Le serveur revérifie tout. */
export function canValidate(trade: TradeView | null, dirty: boolean, busy: boolean): boolean {
  if (!trade || trade.status !== 'open' || busy || dirty || trade.me.validated) return false;
  return trade.me.items.length + trade.partner.items.length + (trade.me.properties?.length ?? 0) + (trade.partner.properties?.length ?? 0) > 0;
}

/** Une modification vient d'annuler des validations : une validation existait, il n'y en a plus,
 *  et la version a changé. */
export function validationsReset(prev: TradeView | null, next: TradeView | null): boolean {
  if (!prev || !next || prev.id !== next.id || next.version === prev.version) return false;
  return (prev.me.validated || prev.partner.validated) && !next.me.validated && !next.partner.validated;
}

/** Joueurs avec qui échanger : membres des groupes présents au même lieu (hors soi). */
export function tradePartners(travel: TravelState | null, myId: string): { user_id: string; name: string }[] {
  const seen = new Set<string>([myId]);
  const out: { user_id: string; name: string }[] = [];
  for (const g of travel?.nearby ?? []) {
    if (g.moving) continue;
    for (const m of g.members) {
      if (seen.has(m.user_id)) continue;
      seen.add(m.user_id);
      out.push(m);
    }
  }
  return out;
}

/** Clé de traduction du message de fin (écrites en entier : le test des traductions les cherche). */
export const END_KEY: Record<TradeEnd, string> = {
  done: 'trade__done',
  cancelled: 'trade__cancelled',
  declined: 'trade__declined',
  expired: 'trade__expired',
};

/** Dernier échange fini à annoncer (récent d'après l'horloge serveur, pas déjà fermé par le joueur). */
export function endedToShow(state: TradeState | null, dismissed: string | null): NonNullable<TradeState['last']> | null {
  const last = state?.last;
  if (!last || last.id === dismissed || state.trade) return null;
  return state.server_time - last.at <= 60 ? last : null;
}

/** Un échange ouvert bloque voyage, craft, farm et usage d'objets (comme le serveur). */
export function isTrading(state: TradeState | null): boolean {
  return state?.trade?.status === 'open';
}
