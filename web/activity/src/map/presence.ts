import type { PlayerMotion } from './geometry';

/** Un groupe placé sur la carte : ses membres et son mouvement. */
export interface Placed {
  key: string;
  names: string[];
  motion: PlayerMotion;
}

/**
 * Position fixe d'un mouvement (lieu, ou arrêt sur une route), `null` s'il avance : deux groupes
 * à la même position fixe se superposeraient exactement.
 */
export function restingSpot(m: PlayerMotion): string | null {
  if (m.kind === 'place') return `place:${m.at.x},${m.at.y}`;
  return m.moving ? null : `road:${m.from.x},${m.from.y}:${m.to.x},${m.to.y}:${m.traveledKm}`;
}

/**
 * Une seule épingle par position fixe, avec tous les présents (noms triés) ; les groupes en
 * mouvement gardent chacun la leur.
 */
export function stackAtSameSpot(groups: Placed[]): Placed[] {
  const out: Placed[] = [];
  const bySpot = new Map<string, Placed>();
  for (const g of groups) {
    const spot = restingSpot(g.motion);
    const stacked = spot ? bySpot.get(spot) : undefined;
    if (stacked) {
      stacked.key = `${stacked.key}+${g.key}`;
      stacked.names.push(...g.names);
      continue;
    }
    const copy = { ...g, names: [...g.names] };
    out.push(copy);
    if (spot) bySpot.set(spot, copy);
  }
  for (const g of out) g.names.sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
  return out;
}
