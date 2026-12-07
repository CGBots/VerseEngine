import type { UniverseClockParams } from '../universeClock';

/** Durée d'une phase (un quart de journée) en temps réel quand la vitesse vaut 100 %. */
const PHASE_SECS_AT_REAL_TIME = 21_600;

/** Horloge qu'aurait l'univers avec ces réglages (même calcul que `universe_time_params`). */
export function clockFor(modifier: number, originSecs: number): UniverseClockParams | null {
  if (!(modifier > 0)) return null;
  return { origin: originSecs, phase_duration_secs: Math.max(1, Math.floor(PHASE_SECS_AT_REAL_TIME / (modifier / 100))) };
}

/** Durée réelle d'une journée de l'univers (s). */
export function realDaySecs(modifier: number): number {
  return modifier > 0 ? 86_400 / (modifier / 100) : Infinity;
}

/** Vitesse saisie en pourcentage (« 150 », « 12,5 » arrondi) → pourcentage entier, ou `null` hors bornes. */
export function parseSpeed(text: string, range: [number, number]): number | null {
  const t = text.trim().replace(',', '.').replace(/\s*%$/, '');
  if (!/^\d+(\.\d+)?$/.test(t)) return null;
  const pct = Math.round(Number(t));
  return pct >= range[0] && pct <= range[1] ? pct : null;
}

/** Secondes Unix → valeurs des champs `date` et `time` (heure locale de l'appareil). */
export function toDateTimeInputs(secs: number): { date: string; time: string } {
  const d = new Date(secs * 1000);
  const p = (n: number) => String(n).padStart(2, '0');
  return { date: `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`, time: `${p(d.getHours())}:${p(d.getMinutes())}` };
}

/** Champs `date` et `time` → secondes Unix, ou `null`. */
export function fromDateTimeInputs(date: string, time: string): number | null {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date) || !/^\d{2}:\d{2}(:\d{2})?$/.test(time)) return null;
  const ms = new Date(`${date}T${time}`).getTime();
  return Number.isFinite(ms) && ms >= 0 ? Math.floor(ms / 1000) : null;
}
