import type { TravelState } from '../api';
import { draftLines, MAX_OFFER_LINES, setAmount, type Draft } from '../trade/model';
import type { LootItem, TheftEnd, TheftState, TheftTarget, TheftTargets } from './api';

export { MAX_OFFER_LINES as MAX_LOOT_LINES, draftLines as lootLines };
export type { Draft as LootDraft };

/** Réglage « délai d'opposition » : tout entier ≥ 0 (0 : le voleur accède au butin tout de suite). */
export const MIN_DELAY_SECS = 0;

/** Délai en secondes → jours, heures, minutes (les secondes restantes sont arrondies à la minute inférieure). */
export function splitDelay(secs: number): { d: string; h: string; m: string } {
  const s = Math.max(0, Math.floor(secs));
  return { d: String(Math.floor(s / 86400)), h: String(Math.floor((s % 86400) / 3600)), m: String(Math.floor((s % 3600) / 60)) };
}

/** Jours, heures, minutes saisis → secondes ; `null` si une saisie n'est pas un entier ≥ 0 (vide = 0). */
export function joinDelay(d: string, h: string, m: string): number | null {
  const part = (v: string) => parseBounded(v.trim() === '' ? '0' : v, 0);
  const [dd, hh, mm] = [part(d), part(h), part(m)];
  if (dd === null || hh === null || mm === null) return null;
  const total = dd * 86400 + hh * 3600 + mm * 60;
  return Number.isSafeInteger(total) ? total : null;
}

/** Entier saisi, ou `null` s'il est invalide ou hors bornes. */
export function parseBounded(text: string, min: number, max = Number.MAX_SAFE_INTEGER): number | null {
  if (!/^\s*\d+\s*$/.test(text)) return null;
  const n = Number(text);
  return n >= min && n <= max ? n : null;
}

/** Quantité choisie pour un objet, bornée à ce qui est disponible (entier ≥ 0), 20 lignes au plus. */
export function setLootAmount(draft: Draft, itemId: string, amount: number, available: number): Draft {
  return setAmount(draft, itemId, amount, available);
}

/** Brouillon ramené à ce qui est encore disponible (le contenu a pu changer). */
export function clampLoot(draft: Draft, items: LootItem[]): Draft {
  const have = new Map(items.map((i) => [i.item_id, i.amount]));
  let next = draft;
  for (const [id, amount] of Object.entries(draft)) {
    const max = have.get(id) ?? 0;
    if (amount > max) next = setAmount(next, id, max, max);
  }
  return next;
}

/** « Prendre » est permis : vol ouvert, au moins une ligne choisie, pas de requête en cours. */
export function canTake(mine: TheftState['mine'], draft: Draft, busy: boolean): boolean {
  return !!mine && mine.status === 'open' && !busy && draftLines(draft).length > 0;
}

/** Le voleur voit-il la phase de choix ? Le serveur décide : `open`. */
export function lootPhase(mine: TheftState['mine']): boolean {
  return mine?.status === 'open';
}

/** Un vol en cours bloque voyage, craft, farm, échange et usage d'objets (comme le serveur). */
export function isStealing(state: TheftState | null): boolean {
  return !!state?.mine;
}

/** Cibles qu'on peut viser : joueurs présents et contenants non protégés. */
export function visibleTargets(targets: TheftTargets | null): { players: TheftTargets['players']; containers: TheftTargets['containers'] } {
  return { players: targets?.players ?? [], containers: (targets?.containers ?? []).filter((c) => !c.protected) };
}

/** « Voler » a un sens : quelqu'un ou un contenant à viser (ou un vol en cours à suivre). */
export function stealPossible(state: TheftState | null, targets: TheftTargets | null): boolean {
  if (state?.mine) return true;
  const v = visibleTargets(targets);
  return v.players.length + v.containers.length > 0;
}

/** Joueurs présents d'après le voyage, en repli tant que `/theft/targets` n'est pas lu. */
export function nearbyCount(travel: TravelState | null, myId: string): number {
  let n = 0;
  for (const g of travel?.nearby ?? []) if (!g.moving) n += g.members.filter((m) => m.user_id !== myId).length;
  return n;
}

export function sameTarget(a: TheftTarget | null, b: TheftTarget): boolean {
  if (!a || a.kind !== b.kind) return false;
  return a.kind === 'player' ? a.user_id === (b as typeof a).user_id : a.tool_id === (b as typeof a).tool_id;
}

/** Clé de traduction du résultat (écrites en entier : le test des traductions les cherche). */
export const END_KEY: Record<TheftEnd, string> = {
  theft__done: 'theft__done',
  theft__failed: 'theft__failed',
  theft__aborted: 'theft__aborted',
  theft__expired: 'theft__expired',
};

/** Résultat à annoncer au voleur : récent d'après l'horloge serveur, pas déjà fermé, pas de vol en cours. */
export function resultToShow(state: TheftState | null, dismissedAt: number | null): NonNullable<TheftState['last']> | null {
  const last = state?.last;
  if (!last || last.at === dismissedAt || state.mine) return null;
  return state.server_time - last.at <= 60 ? last : null;
}

/** Alertes à afficher aux témoins, sans celles que ce client a déjà traitées (le serveur masque les ignorées). */
export function visibleAlerts(state: TheftState | null, handled: ReadonlySet<string>): TheftState['alerts'] {
  return (state?.alerts ?? []).filter((a) => !handled.has(a.id));
}

