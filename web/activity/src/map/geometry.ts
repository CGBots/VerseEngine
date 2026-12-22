import type { MapView } from '../api';

/** Côté de la scène 3D (unités three.js). La carte est ramenée dans [-SIZE/2, SIZE/2]². */
export const SCENE_SIZE = 100;

export interface ScenePoint {
  x: number;
  z: number;
}

/** Projette une position de carte (origine en haut à gauche, y vers le bas) dans la scène. */
export function toScene(x: number, y: number, width: number, height: number): ScenePoint {
  const side = Math.max(width, height) || 1;
  return {
    x: ((x - width / 2) / side) * SCENE_SIZE,
    z: ((y - height / 2) / side) * SCENE_SIZE,
  };
}

/** Point dans le repère de la carte (pixels Azgaar ou unités du placement calculé). */
export interface MapPoint {
  x: number;
  y: number;
}

/**
 * Position d'un groupe sur une route, dans le repère de la carte : interpolation linéaire entre le
 * lieu de départ et la destination, selon la distance parcourue. `null` si un des lieux n'est pas
 * sur la carte.
 */
export function positionOnRoad(
  map: MapView,
  sourceId: string,
  destinationId: string,
  traveledKm: number,
  roadKm: number,
): MapPoint | null {
  const a = map.places.find((p) => p.id === sourceId);
  const b = map.places.find((p) => p.id === destinationId);
  if (!a || !b) return null;
  const t = roadKm > 0 ? Math.min(1, Math.max(0, traveledKm / roadKm)) : 0;
  return { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t };
}

/** Distance parcourue à l'instant `now` (même formule que le serveur, `calculate_distance_at`). */
export function traveledAt(
  traveledKmAtStep: number,
  speedKmh: number,
  stepStart: number | null,
  now: number,
): number {
  if (stepStart == null || speedKmh <= 0) return traveledKmAtStep;
  return traveledKmAtStep + (Math.max(0, now - stepStart) / 3600) * speedKmh;
}

/** Hauteur (0–1) du terrain au point de carte (x, y), échantillon le plus proche. */
export function terrainHeight(map: MapView, x: number, y: number): number {
  const t = map.terrain;
  if (!t || t.cols === 0 || t.rows === 0) return 0;
  const c = Math.min(t.cols - 1, Math.max(0, Math.floor((x / map.width) * t.cols)));
  const r = Math.min(t.rows - 1, Math.max(0, Math.floor((y / map.height) * t.rows)));
  return (t.heights[r * t.cols + c] ?? 0) / 255;
}

/** Vrai si le navigateur peut créer un contexte WebGL (sinon : carte 2D SVG). */
export function webglAvailable(): boolean {
  return (webgl ??= probeWebgl());
}
/**
 * Une seule réponse par page, et le contexte d'essai rendu aussitôt : le navigateur n'en garde qu'une
 * quinzaine, puis détruit le plus ancien, celui de la carte.
 */
let webgl: boolean | undefined;
function probeWebgl(): boolean {
  try {
    const canvas = document.createElement('canvas');
    const gl = (canvas.getContext('webgl2') ?? canvas.getContext('webgl')) as WebGLRenderingContext | null;
    gl?.getExtension('WEBGL_lose_context')?.loseContext();
    return !!gl;
  } catch {
    return false;
  }
}

/** Mouvement du joueur, tel que le serveur l'a décrit à l'instant `refTime` (secondes, heure serveur). */
export type PlayerMotion =
  | { kind: 'place'; at: MapPoint }
  | { kind: 'road'; from: MapPoint; to: MapPoint; path: MapPoint[]; traveledKm: number; roadKm: number; speedKmh: number; refTime: number; moving: boolean };

/**
 * Avancement (0–1) sur la route à l'instant `now`, extrapolé à la vitesse courante, comme le
 * compte à rebours. Ne dépasse jamais l'arrivée : le serveur confirme l'arrivée lui-même.
 */
export function roadProgress(m: Extract<PlayerMotion, { kind: 'road' }>, now: number): number {
  if (m.roadKm <= 0) return 0;
  const km = m.moving ? traveledAt(m.traveledKm, m.speedKmh, m.refTime, now) : m.traveledKm;
  return Math.min(1, Math.max(0, km / m.roadKm));
}

/** Position du joueur à l'instant `now`. */
export function positionAt(m: PlayerMotion, now: number): MapPoint {
  return m.kind === 'place' ? m.at : pointAlong(m.path, roadProgress(m, now));
}

export function lerpPoint(a: MapPoint, b: MapPoint, t: number): MapPoint {
  return { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t };
}

/**
 * Rapproche la valeur affichée de la valeur cible : une correction venue du serveur (changement de
 * vitesse, groupe rejoint) fait glisser l'épingle au lieu de la faire sauter. `tau` : constante de
 * temps en secondes.
 */
export function smoothToward(shown: number, target: number, dtSeconds: number, tau = 0.4): number {
  if (!Number.isFinite(shown)) return target;
  const k = 1 - Math.exp(-Math.max(0, dtSeconds) / tau);
  const next = shown + (target - shown) * k;
  return Math.abs(target - next) < 1e-6 ? target : next;
}

/** Longueurs cumulées le long d'une polyligne (0 au premier point). */
function cumulative(points: MapPoint[]): number[] {
  const acc = [0];
  for (let i = 1; i < points.length; i++) acc.push(acc[i - 1] + Math.hypot(points[i].x - points[i - 1].x, points[i].y - points[i - 1].y));
  return acc;
}

/** Point situé à la fraction `t` (0–1) de la longueur d'une polyligne. */
export function pointAlong(points: MapPoint[], t: number): MapPoint {
  if (points.length === 0) return { x: 0, y: 0 };
  if (points.length === 1) return points[0];
  const acc = cumulative(points);
  const target = Math.min(1, Math.max(0, t)) * acc[acc.length - 1];
  let i = 1;
  while (i < acc.length - 1 && acc[i] < target) i++;
  const seg = acc[i] - acc[i - 1];
  return lerpPoint(points[i - 1], points[i], seg > 0 ? (target - acc[i - 1]) / seg : 0);
}

/** Coupe une polyligne à la fraction `t` : la partie parcourue et la partie restante. */
export function splitAlong(points: MapPoint[], t: number): { traveled: MapPoint[]; remaining: MapPoint[] } {
  if (points.length < 2) return { traveled: points, remaining: points };
  const acc = cumulative(points);
  const target = Math.min(1, Math.max(0, t)) * acc[acc.length - 1];
  const at = pointAlong(points, t);
  const before = points.filter((_, i) => acc[i] < target);
  const after = points.filter((_, i) => acc[i] > target);
  return { traveled: [...before, at], remaining: [at, ...after] };
}

/**
 * Tracé d'une route entre deux lieux, orienté de `from` vers `to` : le tracé Azgaar s'il existe,
 * sinon la ligne droite. Les extrémités sont raccordées aux lieux (les points Azgaar sont au
 * centre des cellules, pas exactement sur le bourg).
 */
export function roadPath(map: MapView, fromId: string, toId: string): MapPoint[] {
  const a = map.places.find((p) => p.id === fromId);
  const b = map.places.find((p) => p.id === toId);
  if (!a || !b) return [];
  const road = map.roads.find((r) => (r.from === fromId && r.to === toId) || (r.from === toId && r.to === fromId));
  let pts: MapPoint[] = (road?.path ?? []).map(([x, y]) => ({ x, y }));
  if (road && road.from !== fromId) pts = pts.reverse();
  const start = { x: a.x, y: a.y };
  const end = { x: b.x, y: b.y };
  const near = (p: MapPoint, q: MapPoint) => Math.hypot(p.x - q.x, p.y - q.y) < 1e-6;
  if (pts.length === 0 || !near(pts[0], start)) pts = [start, ...pts];
  if (!near(pts[pts.length - 1], end)) pts = [...pts, end];
  return smoothPath(pts);
}

/** Points intermédiaires ajoutés entre deux points du tracé par `smoothPath`. */
export const SMOOTH_STEPS = 8;

/**
 * Lisse un tracé en courbe (Catmull-Rom centripète, comme les routes d'Azgaar) : la courbe passe
 * exactement par chaque point d'origine, sans boucle ni dépassement, et n'invente aucun détour
 * (un tracé de deux points reste droit).
 */
export function smoothPath(pts: MapPoint[], steps = SMOOTH_STEPS): MapPoint[] {
  if (pts.length < 3) return pts;
  // Points fantômes aux extrémités, dans le prolongement du premier et du dernier segment.
  const first = { x: 2 * pts[0].x - pts[1].x, y: 2 * pts[0].y - pts[1].y };
  const n = pts.length;
  const last = { x: 2 * pts[n - 1].x - pts[n - 2].x, y: 2 * pts[n - 1].y - pts[n - 2].y };
  const all = [first, ...pts, last];
  const knot = (a: MapPoint, b: MapPoint) => Math.max(Math.sqrt(Math.hypot(b.x - a.x, b.y - a.y)), 1e-9);
  const out: MapPoint[] = [pts[0]];
  for (let i = 1; i < all.length - 2; i++) {
    const [p0, p1, p2, p3] = [all[i - 1], all[i], all[i + 1], all[i + 2]];
    const t1 = knot(p0, p1);
    const t2 = t1 + knot(p1, p2);
    const t3 = t2 + knot(p2, p3);
    const lerp = (a: MapPoint, b: MapPoint, ta: number, tb: number, t: number) => {
      const w = (t - ta) / (tb - ta);
      return { x: a.x + (b.x - a.x) * w, y: a.y + (b.y - a.y) * w };
    };
    for (let k = 1; k < steps; k++) {
      const t = t1 + ((t2 - t1) * k) / steps;
      const a1 = lerp(p0, p1, 0, t1, t);
      const a2 = lerp(p1, p2, t1, t2, t);
      const a3 = lerp(p2, p3, t2, t3, t);
      const b1 = lerp(a1, a2, 0, t2, t);
      const b2 = lerp(a2, a3, t1, t3, t);
      out.push(lerp(b1, b2, t1, t2, t));
    }
    out.push(p2);
  }
  return out;
}

/**
 * Cadrage de départ de la carte 2D : remplit toute la vue (pas de bande vide, même en portrait
 * sur téléphone), centré sur `focus` (le personnage) sans sortir de la carte.
 */
export function initialBox(mapW: number, mapH: number, viewW: number, viewH: number, focus: MapPoint | null) {
  const aspect = viewW > 0 && viewH > 0 ? viewW / viewH : mapW / mapH;
  // Plus grande fenêtre de proportions `aspect` contenue dans la carte.
  let w = mapW;
  let h = w / aspect;
  if (h > mapH) {
    h = mapH;
    w = h * aspect;
  }
  const c = focus ?? { x: mapW / 2, y: mapH / 2 };
  const x = Math.min(mapW - w, Math.max(0, c.x - w / 2));
  const y = Math.min(mapH - h, Math.max(0, c.y - h / 2));
  return { x, y, w, h };
}

/**
 * Échelle des repères 3D (pastilles des lieux, routes), entre 0,2 et 1 : sur une carte dense
 * (Azgaar, des centaines de bourgs), des pastilles de taille fixe se chevaucheraient. L'écart entre
 * lieux est la distance médiane au plus proche voisin ; sous brouillard, où seuls quelques lieux
 * sont envoyés, on le déduit du rayon de la brume (60 % de la longueur médiane des routes).
 */
export function markerScale(map: MapView): number {
  const side = Math.max(map.width, map.height) || 1;
  let spacing: number | null = null;
  if (map.fog && map.fog.radius > 0) spacing = map.fog.radius / 0.6;
  else if (map.places.length >= 2) {
    const nearest = map.places.map((p) =>
      Math.min(...map.places.filter((q) => q !== p).map((q) => Math.hypot(p.x - q.x, p.y - q.y))),
    );
    nearest.sort((a, b) => a - b);
    spacing = nearest[Math.floor(nearest.length / 2)];
  }
  if (spacing === null || !Number.isFinite(spacing)) return 1;
  // Pastille de 1,25 unité de scène pour un écart d'au moins 4 unités (≈ 30 % de l'écart).
  const scene = (spacing / side) * SCENE_SIZE;
  return Math.min(1, Math.max(0.2, (scene * 0.3) / 1.25));
}

/** Rectangle de la scène 3D (centre et dimensions, unités de scène). */
export interface SceneFrame {
  x: number;
  z: number;
  w: number;
  d: number;
}

/**
 * Zone à cadrer au départ : les lieux (avec une marge), pas toute la carte, qui est surtout de la
 * mer sur bien des cartes. Toute la carte s'il y a moins de deux lieux.
 */
export function placesFrame(map: MapView, margin = 0.15): SceneFrame {
  const side = Math.max(map.width, map.height) || 1;
  const full: SceneFrame = { x: 0, z: 0, w: (map.width / side) * SCENE_SIZE, d: (map.height / side) * SCENE_SIZE };
  if (map.places.length < 2) return full;
  const pts = map.places.map((p) => toScene(p.x, p.y, map.width, map.height));
  const xs = pts.map((p) => p.x), zs = pts.map((p) => p.z);
  const [x0, x1, z0, z1] = [Math.min(...xs), Math.max(...xs), Math.min(...zs), Math.max(...zs)];
  const w = Math.max(x1 - x0, 1), d = Math.max(z1 - z0, 1);
  const m = margin * Math.max(w, d);
  return { x: (x0 + x1) / 2, z: (z0 + z1) / 2, w: Math.min(full.w, w + 2 * m), d: Math.min(full.d, d + 2 * m) };
}

/**
 * Distance de la caméra pour que `frame` tienne dans la vue, quel que soit le format de l'écran
 * (`aspect` = largeur / hauteur) : la largeur contre le champ horizontal, la profondeur (vue de
 * biais, d'où `elevationSin`) contre le champ vertical.
 */
export function fitDistance(frame: SceneFrame, fovDeg: number, aspect: number, elevationSin: number): number {
  const tanV = Math.tan((fovDeg * Math.PI) / 360);
  const tanH = tanV * Math.max(aspect, 0.1);
  return Math.max(frame.w / 2 / tanH, ((frame.d / 2) * elevationSin) / tanV) * 1.08;
}

/**
 * Inclinaison de la vue (angle au-dessus de l'horizon, en degrés) selon le format de l'écran : vue
 * de trois quarts sur un écran large, plus plongeante sur un écran en hauteur, pour que la carte
 * remplisse l'écran au lieu d'une bande au milieu.
 */
export function viewElevation(aspect: number): number {
  const t = Math.min(1, Math.max(0, (1.3 - aspect) / 0.7));
  return 48 + t * 24;
}

/**
 * Cadrage de départ de la carte 2D hors brouillard (unités de la carte) : les lieux avec une marge (leurs noms ne touchent jamais le
 * bord de la vue), sinon toute la carte. La marge vaut 6 % du plus grand côté de la carte, et la
 * zone au moins un quart de la carte (un ou deux lieux seuls ne remplissent pas l'écran).
 */
export function placesBox(map: MapView): { x: number; y: number; w: number; h: number } {
  const side = Math.max(map.width, map.height) || 1;
  if (map.places.length === 0) return { x: 0, y: 0, w: map.width, h: map.height };
  const xs = map.places.map((p) => p.x), ys = map.places.map((p) => p.y);
  const pad = side * 0.06;
  const min = side * 0.25;
  let x0 = Math.min(...xs) - pad, x1 = Math.max(...xs) + pad;
  // Le nom est au-dessus du lieu : un peu plus de marge en haut.
  let y0 = Math.min(...ys) - pad * 1.3, y1 = Math.max(...ys) + pad;
  if (x1 - x0 < min) [x0, x1] = [(x0 + x1 - min) / 2, (x0 + x1 + min) / 2];
  if (y1 - y0 < min) [y0, y1] = [(y0 + y1 - min) / 2, (y0 + y1 + min) / 2];
  return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

/** Une vue cadrée ne montre jamais plus de 1,5 fois la zone qui remplirait exactement l'écran :
 * une carte très large sur un téléphone en portrait serait sinon minuscule. */
const MAX_CONTAIN = 1.5;

/**
 * Fenêtre de départ de la carte 2D, aux proportions de la vue : `frame` entier si possible, sinon
 * (proportions trop différentes) une fenêtre plus serrée, centrée sur `center` (le personnage) sans
 * sortir de `frame`.
 */
export function frameView(frame: { x: number; y: number; w: number; h: number }, viewW: number, viewH: number, center: MapPoint | null = null) {
  const aspect = viewW > 0 && viewH > 0 ? viewW / viewH : frame.w / frame.h;
  const contain = Math.max(frame.w, frame.h * aspect);
  const cover = Math.min(frame.w, frame.h * aspect);
  const w = Math.min(contain, cover * MAX_CONTAIN);
  const h = w / aspect;
  const c = center ?? { x: frame.x + frame.w / 2, y: frame.y + frame.h / 2 };
  const place = (pos: number, size: number, start: number, length: number) =>
    size >= length ? start + length / 2 - size / 2 : Math.min(start + length - size, Math.max(start, pos - size / 2));
  return { x: place(c.x, w, frame.x, frame.w), y: place(c.y, h, frame.y, frame.h), w, h };
}
