import type { UniverseClockParams } from './universeClock';

/** Temps qu'il fait (`weather/mod.rs`), du plus sec au plus humide. */
export type Weather = 'canicule' | 'beau' | 'nuageux' | 'pluie' | 'tempete';
export type Season = 'printemps' | 'ete' | 'automne' | 'hiver';

/** Météo envoyée par le serveur : aujourd'hui et les jours suivants. `null` : pas de météo. */
export interface WeatherInfo {
  climate: string;
  days: { day: number; weather: Weather; season: Season }[];
}

export const WEATHER_ICON: Record<Weather, string> = {
  canicule: '🌡️',
  beau: '☀️',
  nuageux: '☁️',
  pluie: '🌧️',
  tempete: '⛈️',
};

/** Numéro du jour de l'univers à l'instant `now` (même calcul que `universe::time::world_time`). */
export function universeDay(now: number, p: UniverseClockParams): number {
  const cycle = Math.max(1, Math.floor(p.phase_duration_secs)) * 4;
  return Math.floor(Math.max(0, Math.floor(now) - p.origin) / cycle);
}

/** Météo du jour `day` et du lendemain ; `today` absent : la session est à relire. */
export function weatherAt(info: WeatherInfo | null, day: number) {
  const find = (d: number) => info?.days.find((x) => x.day === d);
  return { today: find(day), tomorrow: find(day + 1) };
}
