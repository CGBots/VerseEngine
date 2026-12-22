import type { CharacterView, MapView, TravelView } from '../api';
import type { ShuttleKind } from '../shuttle/api';
import { roadPath, type PlayerMotion } from './geometry';

/** Mouvement d'un groupe à partir de sa position (lieu ou route) et de son trajet, tels que le
 *  serveur les décrit à `serverTime`. `null` si un lieu manque sur la carte. */
export function motionOf(map: MapView, loc: CharacterView['location'], travel: TravelView | null, serverTime: number): PlayerMotion | null {
  if (!loc) return null;
  if (loc.kind === 'place') {
    const p = map.places.find((x) => x.id === loc.id);
    return p ? { kind: 'place', at: { x: p.x, y: p.y } } : null;
  }
  const from = map.places.find((x) => x.id === loc.source_id);
  const to = map.places.find((x) => x.id === loc.destination_id);
  // Un bout du trajet manque sur la carte (carte pas encore relue après un déplacement) : le
  // pointeur reste sur le bout connu plutôt que de disparaître.
  if (!from || !to) {
    const known = from ?? to;
    return known ? { kind: 'place', at: { x: known.x, y: known.y } } : null;
  }
  if (!travel) return { kind: 'place', at: { x: from.x, y: from.y } };
  return {
    kind: 'road',
    from: { x: from.x, y: from.y },
    to: { x: to.x, y: to.y },
    // Tracé réel de la route (import Azgaar), sinon ligne droite.
    path: roadPath(map, from.id, to.id),
    traveledKm: travel.traveled_km,
    roadKm: travel.traveled_km + (travel.remaining_km ?? 0),
    speedKmh: travel.speed_kmh,
    refTime: serverTime,
    moving: travel.rolling,
  };
}

/** Personnes au même endroit que le joueur (lui compris) : badge sur son épingle, liste au clic. */
export interface Company {
  count: number;
  onClick: (at?: { x: number; y: number }) => void;
}

/** Rayon de la zone de clic d'un lieu, en pixels, et place laissée à ses voisins. */
const PLACE_HIT_PX = 12;

/** Demi-distance de chaque lieu à son plus proche voisin : deux zones de clic ne se recouvrent jamais. */
export function placeReach(places: { id: string; x: number; y: number }[]): Map<string, number> {
  return new Map(places.map((p) => [p.id, places.reduce((d, o) => (o.id === p.id ? d : Math.min(d, Math.hypot(o.x - p.x, o.y - p.y) / 2)), Infinity)]));
}
/** Rayon de clic d'un lieu : confortable, jamais plus petit que son point (`dot`). */
export const placeHit = (reach: number, dot: number, unit: number) => Math.max(dot, Math.min(PLACE_HIT_PX * unit, reach));

/** Lieux qui portent une épingle : leur nom s'écrit dessous. Les navettes se posent à côté du lieu. */
export function pinnedPlaces(places: { id: string; x: number; y: number }[], motion: PlayerMotion | null, others: OtherGroup[] | undefined): Set<string> {
  const at = [motion, ...(others ?? []).filter((o) => !o.shuttle).map((o) => o.motion)].flatMap((m) => (m?.kind === 'place' ? [`${m.at.x},${m.at.y}`] : []));
  return new Set(places.filter((p) => at.includes(`${p.x},${p.y}`)).map((p) => p.id));
}

/** Autre groupe affiché sur la carte (mode spectateur). */
export interface OtherGroup {
  key: string;
  name: string;
  motion: PlayerMotion;
  /** Navette : médaillon de ce type au lieu d'une épingle. */
  shuttle?: ShuttleKind;
  /** Personnes sur l'épingle (plusieurs groupes au même endroit) : le nombre s'affiche dessus. */
  count?: number;
  /** Clic (monter à bord ; liste des présents), avec la position du pointeur à l'écran. */
  onClick?: (at?: { x: number; y: number }) => void;
}
