import type { BanInfo } from '../api';
import type { Translator } from '../i18n';

/** Unités de durée d'un bannissement temporaire, en secondes. */
export const BAN_UNITS = { hours: 3600, days: 86_400, weeks: 604_800 } as const;
export type BanUnit = keyof typeof BAN_UNITS;
/** Libellé de chaque unité (clés écrites en entier : le test des traductions les retrouve). */
export const BAN_UNIT_KEYS: Record<BanUnit, string> = { hours: 'activity_ui__ban_unit_hours', days: 'activity_ui__ban_unit_days', weeks: 'activity_ui__ban_unit_weeks' };

/** Bornes du serveur (`characters::ban`). */
export const MIN_BAN_SECS = 60;
export const MAX_BAN_SECS = 10 * 365 * 86_400;

/** Durée en secondes d'un nombre saisi, `null` si elle n'est pas valable. */
export function banDuration(amount: string, unit: BanUnit): number | null {
  const n = Number(amount.replace(',', '.'));
  if (!Number.isFinite(n) || n <= 0) return null;
  const secs = Math.round(n * BAN_UNITS[unit]);
  return secs >= MIN_BAN_SECS && secs <= MAX_BAN_SECS ? secs : null;
}

/** « Banni jusqu'au … » ou « Banni définitivement ». */
export function banText(t: Translator, ban: BanInfo, locale: string): string {
  return ban.until === null
    ? t('activity_ui__ban_permanent')
    : t('activity_ui__ban_until', { date: new Date(ban.until * 1000).toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'short' }) });
}
