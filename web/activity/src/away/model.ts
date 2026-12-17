import type { Translator } from '../i18n';
import type { AwayGroup, AwaySummary, ItemLine, Names } from './api';

/** Une ligne du panneau « Pendant votre absence ». */
export interface AwayLine {
  kind: AwayGroup['kind'];
  text: string;
}

/** « A, B, C » puis « et N de plus » si le serveur a tronqué la liste. */
export function formatNames(t: Translator, n: Names): string {
  const list = n.names.join(', ');
  if (n.more <= 0) return list;
  const more = t('activity_ui__away_more', { count: n.more });
  return list ? `${list} ${more}` : more;
}

/** « 3× Pain, 1× Bois » ; « rien » pour une liste vide (fouille bredouille). */
export function formatItems(t: Translator, items: ItemLine[]): string {
  if (items.length === 0) return t('activity_ui__away_nothing');
  return items.map((i) => `${i.amount}× ${i.name}`).join(', ');
}

/** Le panneau est-il à montrer ? Un résumé non vide, pas encore fermé dans cet onglet. */
export function shouldShowAway(summary: AwaySummary | null, dismissedUntil: number | null): boolean {
  if (!summary || !summary.away || summary.groups.length === 0 || summary.until == null) return false;
  return dismissedUntil == null || dismissedUntil < summary.until;
}

/** Une ligne par groupe, dans l'ordre du serveur. Les clés sont écrites en entier (test des
 *  traductions `every_activity_key_is_translated`). */
export function awayLines(t: Translator, groups: AwayGroup[]): AwayLine[] {
  const names = (n: Names) => formatNames(t, n);
  const items = (l: ItemLine[]) => formatItems(t, l);
  return groups.map((g): AwayLine => {
    switch (g.kind) {
      case 'arrivals':
        return { kind: g.kind, text: t('activity_ui__away_arrivals', { count: g.count, places: names(g.places) }) };
      case 'teleported':
        return { kind: g.kind, text: t('activity_ui__away_teleported', { count: g.count, places: names(g.places) }) };
      case 'group_joined':
        return { kind: g.kind, text: t('activity_ui__away_group_joined', { count: g.count, names: names(g.names) }) };
      case 'group_left':
        return { kind: g.kind, text: t('activity_ui__away_group_left', { count: g.count, names: names(g.names) }) };
      case 'group_invites':
        return { kind: g.kind, text: t('activity_ui__away_group_invites', { count: g.count, names: names(g.names) }) };
      case 'craft_done':
        return { kind: g.kind, text: t('activity_ui__away_craft_done', { count: g.count, items: items(g.items) }) };
      case 'farm_done':
        return { kind: g.kind, text: t('activity_ui__away_farm_done', { count: g.count, items: items(g.items) }) };
      case 'trades_done':
        return { kind: g.kind, text: t('activity_ui__away_trades_done', { count: g.count, names: names(g.partners), received: items(g.received), given: items(g.given) }) };
      case 'trade_proposals':
        return { kind: g.kind, text: t('activity_ui__away_trade_proposals', { count: g.count, names: names(g.names) }) };
      case 'shop_bought':
        return { kind: g.kind, text: t('activity_ui__away_shop_bought', { count: g.count, items: items(g.items), paid: items(g.paid) }) };
      case 'shop_sold':
        return { kind: g.kind, text: t('activity_ui__away_shop_sold', { count: g.count, items: items(g.items), earned: items(g.earned) }) };
      case 'thefts_suffered':
        // Jamais le voleur (D3) : le serveur ne l'envoie pas, et le texte n'a pas de place pour lui.
        return { kind: g.kind, text: t('activity_ui__away_thefts_suffered', { count: g.count, places: names(g.places), items: items(g.items) }) };
      case 'thefts_stopped':
        return { kind: g.kind, text: t('activity_ui__away_thefts_stopped', { count: g.count, names: names(g.names) }) };
      case 'thefts_done':
        return { kind: g.kind, text: t('activity_ui__away_thefts_done', { count: g.count, names: names(g.targets), items: items(g.items) }) };
      case 'thefts_failed':
        return { kind: g.kind, text: t('activity_ui__away_thefts_failed', { count: g.stopped + g.expired, stopped: g.stopped, expired: g.expired }) };
    }
  });
}
