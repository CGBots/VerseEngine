import type { AdminPlayer, CharacterRequests } from '../api';
import type { Translator } from '../i18n';

/** Valeurs de départ du formulaire d'acceptation : la base de chaque statistique visible. */
export function initialStats(stats: CharacterRequests['stats']): Record<string, string> {
  return Object.fromEntries(stats.map((s) => [s.name, s.value]));
}

/** Position d'un joueur en une ligne : lieu, route, ou nulle part ; taille du groupe. */
export function positionText(t: Translator, p: AdminPlayer): string {
  const where = p.location
    ? p.location.kind === 'road'
      ? t('activity_ui__admin_on_road', { road: p.location.name ?? '?' })
      : p.location.name ?? '?'
    : t('activity_ui__admin_nowhere');
  return p.group_size > 1 ? `${where} · ${t('activity_ui__group_size', { count: p.group_size })}` : where;
}
