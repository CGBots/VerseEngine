// Icônes de relief d'Azgaar (montagnes, collines, arbres…) : jeux d'icônes servis par
// `public/relief/<jeu>.json` (générés par web/azgaar/relief-icons.mjs, licence MIT d'Azgaar).
import { useEffect, useState } from 'react';
import type { ReliefSet } from './mapTheme';

/** Types dans l'ordre du serveur (`relief::RELIEF_TYPES`). */
export const RELIEF_TYPES = ['mount', 'mountSnow', 'vulcan', 'hill', 'dune', 'deciduous', 'conifer', 'coniferSnow', 'acacia', 'palm', 'grass', 'swamp', 'cactus', 'deadTree'] as const;

interface IconSet {
  art: Record<string, { v: string; a: Record<string, string>; b: string }>;
  slots: Record<string, string>;
}

const loaded = new Map<ReliefSet, Promise<IconSet | null>>();

function load(set: ReliefSet): Promise<IconSet | null> {
  let p = loaded.get(set);
  if (!p) {
    p = fetch(`/relief/${set}.json`).then((r) => (r.ok ? (r.json() as Promise<IconSet>) : null)).catch(() => null);
    loaded.set(set, p);
  }
  return p;
}

/** Nom de la case d'une icône (`mount-3`), d'après son code serveur (type × 8 + variante). */
export function slotOf(code: number): string | null {
  const type = RELIEF_TYPES[code >> 3];
  return type ? `${type}-${code & 7}` : null;
}

const attr = (s: string) => s.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');

/** `<symbol>` de chaque art du jeu, identifiés `${prefix}-${art}` (ex. `r1-mount-2`). */
export function symbolsMarkup(set: IconSet, prefix: string): string {
  return Object.entries(set.art)
    .map(([name, { v, a, b }]) => {
      const attrs = Object.entries(a).map(([k, val]) => ` ${k}="${attr(val)}"`).join('');
      return `<symbol id="${attr(prefix)}-${name}" viewBox="${attr(v)}" overflow="visible"><g${attrs}>${b}</g></symbol>`;
    })
    .join('');
}

/** Jeu d'icônes chargé (null tant qu'il charge, ou s'il manque). */
export function useReliefSet(set: ReliefSet | null): IconSet | null {
  const [state, setState] = useState<{ set: ReliefSet; icons: IconSet | null } | null>(null);
  useEffect(() => {
    if (!set) return;
    let alive = true;
    load(set).then((icons) => alive && setState({ set, icons }));
    return () => {
      alive = false;
    };
  }, [set]);
  return state && state.set === set ? state.icons : null;
}

export type { IconSet as ReliefIconSet };

/** Côté maximal de l'image du relief (pixels). */
const RASTER_MAX = 4096;
/** Côté des icônes pré-dessinées, réduites ensuite à leur taille. */
const SPRITE = 128;

export interface ReliefStyle {
  set: ReliefSet;
  size: number;
  stroke: string;
}

/** Échelle de l'image du relief : pixels par unité de carte. */
export function reliefRasterScale(width: number, height: number): number {
  return Math.min(4, RASTER_MAX / Math.max(1, width), RASTER_MAX / Math.max(1, height));
}

/** Boîte dessinée d'une icône (taille du thème appliquée autour de son centre). */
export function iconBox(codes: number[], i: number, size: number): { x: number; y: number; d: number } {
  const s = codes[i + 3] / 10;
  const d = s * size;
  const shift = (d - s) / 2;
  return { x: codes[i + 1] / 10 - shift, y: codes[i + 2] / 10 - shift, d };
}

/**
 * Taille relative des icônes à l'échelle `unit` (unités de carte par pixel) : 1 sur la carte
 * entière (`wholeMap`), puis elles grossissent comme la racine carrée du zoom seulement.
 * Par paliers d'un quart d'octave : l'image n'est refaite qu'à chaque palier.
 */
export function reliefZoomFactor(unit: number, wholeMap: number): number {
  if (!(unit > 0) || !(wholeMap > 0) || unit >= wholeMap) return 1;
  const f = Math.sqrt(unit / wholeMap);
  return Math.pow(2, Math.round(Math.log2(f) * 4) / 4);
}

/** Icônes du jeu pré-dessinées (une par art, `SPRITE` pixels), par jeu et couleur de trait. */
const sprites = new Map<string, Promise<Map<string, CanvasImageSource>>>();

function spriteSheet(set: IconSet, style: ReliefStyle): Promise<Map<string, CanvasImageSource>> {
  const key = `${style.set}|${style.stroke}`;
  let p = sprites.get(key);
  if (!p) {
    p = Promise.all(
      Object.keys(set.art).map(async (name) => {
        const img = await artImage(set, name, style.stroke);
        if (!img) return null;
        const c = document.createElement('canvas');
        c.width = c.height = SPRITE;
        c.getContext('2d')?.drawImage(img, 0, 0, SPRITE, SPRITE);
        return [name, c] as const;
      }),
    ).then((all) => new Map(all.filter((e): e is readonly [string, HTMLCanvasElement] => !!e)));
    sprites.set(key, p);
  }
  return p;
}

function artImage(set: IconSet, name: string, stroke: string): Promise<HTMLImageElement | null> {
  const { v, a, b } = set.art[name];
  const attrs = Object.entries({ stroke, ...a }).map(([k, val]) => ` ${k}="${attr(val)}"`).join('');
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${attr(v)}" width="${SPRITE}" height="${SPRITE}"><g${attrs}>${b}</g></svg>`;
  return new Promise((resolve) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => resolve(null);
    img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
  });
}

/**
 * Toutes les icônes dessinées dans une image (URL d'objet, à libérer) : des milliers de `<use>`
 * rendraient chaque image du déplacement très lente ; une image ne coûte presque rien.
 */
export async function reliefIconsImage(codes: number[], set: IconSet, style: ReliefStyle, width: number, height: number): Promise<string | null> {
  if (typeof document === 'undefined') return null;
  const k = reliefRasterScale(width, height);
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(width * k));
  canvas.height = Math.max(1, Math.round(height * k));
  const ctx = canvas.getContext('2d');
  if (!ctx) return null;
  ctx.imageSmoothingQuality = 'high';
  const images = await spriteSheet(set, style);
  for (let i = 0; i + 3 < codes.length; i += 4) {
    const img = images.get(set.slots[slotOf(codes[i]) ?? ''] ?? '');
    if (!img) continue;
    const { x, y, d } = iconBox(codes, i, style.size);
    ctx.drawImage(img, x * k, y * k, d * k, d * k);
  }
  const blob = await new Promise<Blob | null>((r) => canvas.toBlob(r, 'image/webp', 0.9));
  return blob ? URL.createObjectURL(blob) : null;
}

/** Indices (dans `codes`) des icônes qui touchent le rectangle, dans l'ordre de dessin. */
export function iconsIn(codes: number[], size: number, r: { x: number; y: number; w: number; h: number }): number[] {
  const out: number[] = [];
  for (let i = 0; i + 3 < codes.length; i += 4) {
    const { x, y, d } = iconBox(codes, i, size);
    if (x <= r.x + r.w && y <= r.y + r.h && x + d >= r.x && y + d >= r.y) out.push(i);
  }
  return out;
}
