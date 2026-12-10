import type { SearchOption } from '../components/SearchSelect';
import type { PlayerRef, PropertyState, PropertyView } from './api';

/** Autorisés au plus par propriété (`property::logic::MAX_AUTHORIZED`). */
export const MAX_AUTHORIZED = 25;
/** Prix maximal (`property::logic::MAX_PRICE`). */
export const MAX_PRICE = 1_000_000_000;

/** Statut affiché d'une propriété : clés écrites en entier (le test des traductions les cherche). */
export function statusKey(p: PropertyView): string {
  if (p.mine) return 'activity_ui__property_status_mine';
  if (p.owner) return 'activity_ui__property_status_owned';
  if (p.for_sale) return 'activity_ui__property_status_for_sale';
  return 'activity_ui__property_status_unlisted';
}

/** « Acheter » : à vendre, au lieu où le joueur est, et assez de monnaie (le serveur revérifie). */
export function canBuy(p: PropertyView, state: PropertyState | null): boolean {
  if (!state || !p.for_sale || p.price === null || state.place_id !== p.place_id) return false;
  return p.price === 0 || (state.currency !== null && state.balance >= p.price);
}

/** « Entrer » : au lieu, pas déjà dedans, pas d'effraction en cours. */
export function canEnter(p: PropertyView, state: PropertyState | null): boolean {
  if (!state || state.place_id !== p.place_id || state.intrusion) return false;
  return state.inside?.property_id !== p.id;
}

/** Joueurs proposés à l'autorisation : tous sauf ceux déjà autorisés. */
export function candidateOptions(players: PlayerRef[], authorized: PlayerRef[]): SearchOption[] {
  const taken = new Set(authorized.map((a) => a.user_id));
  return players.filter((p) => !taken.has(p.user_id)).map((p) => ({ id: p.user_id, label: p.name }));
}

/** Liste après ajout d'un joueur (sans doublon, bornée) ; `null` si elle est pleine. */
export function withAuthorized(list: string[], userId: string): string[] | null {
  if (!userId || list.includes(userId)) return list;
  if (list.length >= MAX_AUTHORIZED) return null;
  return [...list, userId];
}

export function withoutAuthorized(list: string[], userId: string): string[] {
  return list.filter((u) => u !== userId);
}

/** Alertes à montrer : celles que le joueur n'a pas déjà fermées dans cette session. */
export function visibleAlerts(state: PropertyState | null, dismissed: ReadonlySet<string>): PropertyState['alerts'] {
  return (state?.alerts ?? []).filter((a) => !dismissed.has(a.id));
}

/** Prix saisi par l'admin : entier de 0 à [`MAX_PRICE`], `null` si vide, `undefined` si invalide. */
export function parsePrice(text: string): number | null | undefined {
  const t = text.trim();
  if (t === '') return null;
  if (!/^\d+$/.test(t)) return undefined;
  const n = Number(t);
  return n <= MAX_PRICE ? n : undefined;
}

/** Temps d'entrée saisi (secondes, entier ≥ 0 ; vide = 0), `undefined` si invalide. */
export function parseSecs(text: string): number | undefined {
  const t = text.trim();
  if (t === '') return 0;
  if (!/^\d+$/.test(t)) return undefined;
  const n = Number(t);
  return Number.isSafeInteger(n) ? n : undefined;
}

/** Propriétés que le joueur peut ajouter à son offre d'échange (les siennes, pas déjà offertes). */
export function offerable(mine: PropertyView[], offered: string[]): PropertyView[] {
  return mine.filter((p) => !offered.includes(p.id));
}
