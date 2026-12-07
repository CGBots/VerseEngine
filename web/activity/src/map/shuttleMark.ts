import type { ShuttleKind } from '../shuttle/api';

/** Navette sur la carte : médaillon sombre, liseré fin, pictogramme du type. Mêmes couleurs en 2D et 3D. */
export const SHUTTLE_COLORS = { disc: '#121a22', ring: '#86cfd3', glyph: '#e4f4f4' };

/** Pictogrammes (repère 24 × 24, tracés au trait) : voiture, voilier, aile. */
export const SHUTTLE_GLYPH: Record<ShuttleKind, string> = {
  land: 'M3 16V8a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v8zM3 11.5h18M9 18a2 2 0 1 1-4 0M19 18a2 2 0 1 1-4 0',
  sea: 'M12 3.5v12M12 4l6 8.5h-6M12 7l-5.5 5.5H12M3.5 15.8h17l-2.7 4.2H6.2z',
  air: 'M20.5 3.5L3.5 10.3l6.8 3.4 3.4 6.8zM10.3 13.7l4.4-4.4',
};

/** À bord : le voyageur est cerclé comme sa navette, qu'il remplace sur la carte. */
export interface RiderMark {
  kind: ShuttleKind;
  /** Descendre (à un arrêt). */
  onClick?: () => void;
}

export const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
