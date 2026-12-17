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
