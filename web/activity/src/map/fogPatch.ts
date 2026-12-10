/**
 * Zone et résolution des volutes de la brume 2D (`Fog2D`) : comme des tuiles de carte, l'image des
 * volutes ne couvre que la vue (plus une marge pour la dérive) à la résolution de l'écran. Elle est
 * recalculée quand on zoome (palier de résolution) ou qu'on sort de la zone couverte ; sinon elle
 * ne fait que glisser.
 */

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Patch {
  region: Rect;
  /** Pixels de l'image par unité de carte (puissance de 2). */
  ppu: number;
  /** Amplitude de la dérive (unités de carte) : proportionnelle à la vue, pour une vitesse
   *  apparente identique à tous les zooms et une image qui reste petite (donc nette). */
  drift: number;
}

/** Côté max d'une image de volutes (pixels). */
export const MAX_PATCH_PX = 4096;
/** Résolution max (pixels par unité de carte). */
const MAX_PPU = 8;

const intersect = (a: Rect, b: Rect): Rect => {
  const x = Math.max(a.x, b.x), y = Math.max(a.y, b.y);
  const x1 = Math.min(a.x + a.width, b.x + b.width), y1 = Math.min(a.y + a.height, b.y + b.height);
  return { x, y, width: Math.max(0, x1 - x), height: Math.max(0, y1 - y) };
};
const contains = (outer: Rect, inner: Rect) =>
  inner.x >= outer.x - 1e-6 && inner.y >= outer.y - 1e-6 && inner.x + inner.width <= outer.x + outer.width + 1e-6 && inner.y + inner.height <= outer.y + outer.height + 1e-6;
const grow = (r: Rect, d: number): Rect => ({ x: r.x - d, y: r.y - d, width: r.width + 2 * d, height: r.height + 2 * d });

/**
 * Volutes à calculer pour la vue `view` (unités de carte), affichée à `unit` unités par pixel
 * d'écran (`dpr` : densité de l'écran). `full` : zone maximale (carte et marge), `drift` :
 * amplitude de la dérive. Renvoie `current` s'il convient encore (rien à recalculer).
 */
export function wantedPatch(view: Rect, unit: number, dpr: number, full: Rect, maxDrift: number, current: Patch | null): Patch {
  const drift = Math.min(maxDrift, Math.max(view.width, view.height) * 0.12);
  const needed = Math.min(MAX_PPU, Math.max(0.125, dpr / Math.max(1e-9, unit)));
  let ppu = 2 ** Math.ceil(Math.log2(needed));
  if (current && current.ppu === ppu && contains(current.region, intersect(grow(view, current.drift), full))) return current;
  // Nouvelle image : la vue, la dérive et une marge pour se déplacer un peu sans recalcul.
  const pad = drift + Math.max(view.width, view.height) * 0.3;
  let region = intersect(grow(view, pad), full);
  // Bords alignés (stabilité) ; résolution réduite si l'image serait trop grande.
  while (ppu > 0.125 && Math.max(region.width, region.height) * ppu > MAX_PATCH_PX) ppu /= 2;
  const step = 64 / ppu;
  const x0 = Math.floor(region.x / step) * step, y0 = Math.floor(region.y / step) * step;
  const x1 = Math.ceil((region.x + region.width) / step) * step, y1 = Math.ceil((region.y + region.height) / step) * step;
  region = intersect({ x: x0, y: y0, width: x1 - x0, height: y1 - y0 }, full);
  return { region, ppu, drift };
}
