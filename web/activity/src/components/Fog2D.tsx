import { useEffect, useMemo, useState, type CSSProperties } from 'react';
import type { MapView } from '../api';
import { fogShapes, type FogShapes } from '../map/fog';
import { useMapTheme } from '../map/themeStore';
import { wantedPatch, type Patch } from '../map/fogPatch';

/** Largeur max (pixels) de l'image du masque : les bords de la brume sont doux, pas besoin de plus. */
const MASK_MAX_PX = 1600;
/** Zone où les volutes et la brume sont calculées, en largeurs et hauteurs de carte autour
 *  d'elle. La vue ne dézoome pas au-delà de la carte entière (`limitView`) : sa partie visible
 *  dépasse au plus d'une carte et demie (écran de téléphone en hauteur sur une carte large). */
const WISPS_REACH = 2;
/** Bords des images de volutes fondus (part de leur taille) : aucune arête visible, même si la
 *  vue dépasse l'image un instant (déplacement rapide, avant le recalcul). */
const WISPS_FEATHER = 0.06;

/** Volutes d'origine (bruit `feTurbulence` d'Azgaar, gris-bleu translucide), en SVG autonome. */
function turbulenceSvg(region: { x: number; y: number; width: number; height: number }, px: number, freq: number, seed: number): string {
  const { x, y, width, height } = region;
  const ph = Math.max(1, Math.round((px * height) / width));
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${ph}" viewBox="${x} ${y} ${width} ${height}">`
    + `<filter id="n" filterUnits="userSpaceOnUse" x="${x}" y="${y}" width="${width}" height="${height}">`
    + `<feTurbulence type="fractalNoise" baseFrequency="${freq}" numOctaves="4" seed="${seed}"/>`
    + `<feColorMatrix type="matrix" values="0 0 0 0 0.88  0 0 0 0 0.9  0 0 0 0 0.94  0.9 0 0 0 -0.15"/>`
    + `</filter><rect x="${x}" y="${y}" width="${width}" height="${height}" filter="url(#n)"/></svg>`;
}

/** Images récentes (les plus anciennes sont libérées : elles peuvent peser plusieurs Mo). */
const wispsCache = new Map<string, Promise<string>>();
const MAX_CACHED_WISPS = 8;

/**
 * Volutes calculées **une fois** en image : le navigateur dessine le bruit d'origine dans un
 * canevas, puis l'image n'est plus que déplacée. Avant, il recalculait ce bruit plein écran
 * 15 fois par seconde (saccades). Repli : l'image SVG elle-même si le canevas est refusé.
 */
function wispsImage(region: { x: number; y: number; width: number; height: number }, freq: number, seed: number, ppu: number): Promise<string> {
  const px = Math.max(16, Math.round(region.width * ppu));
  const key = `${region.x}|${region.y}|${region.width}|${region.height}|${freq}|${seed}|${px}`;
  const hit = wispsCache.get(key);
  if (hit) return hit;
  const svgUrl = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(turbulenceSvg(region, px, freq, seed))}`;
  const job = (async () => {
    try {
      const img = new Image();
      img.src = svgUrl;
      await img.decode();
      const canvas = document.createElement('canvas');
      canvas.width = img.naturalWidth || px;
      canvas.height = img.naturalHeight || Math.round((px * region.height) / region.width);
      const ctx = canvas.getContext('2d');
      if (!ctx) return svgUrl;
      ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
      // Bords fondus : on multiplie l'opacité par un dégradé horizontal puis vertical.
      ctx.globalCompositeOperation = 'destination-in';
      for (const [w, h, horizontal] of [[canvas.width, canvas.height, true], [canvas.width, canvas.height, false]] as const) {
        const g = horizontal ? ctx.createLinearGradient(0, 0, w, 0) : ctx.createLinearGradient(0, 0, 0, h);
        g.addColorStop(0, 'rgba(0,0,0,0)');
        g.addColorStop(WISPS_FEATHER, 'rgba(0,0,0,1)');
        g.addColorStop(1 - WISPS_FEATHER, 'rgba(0,0,0,1)');
        g.addColorStop(1, 'rgba(0,0,0,0)');
        ctx.fillStyle = g;
        ctx.fillRect(0, 0, w, h);
      }
      ctx.globalCompositeOperation = 'source-over';
      const blob = await new Promise<Blob | null>((ok) => canvas.toBlob(ok, 'image/png'));
      return blob ? URL.createObjectURL(blob) : svgUrl;
    } catch {
      return svgUrl;
    }
  })();
  wispsCache.set(key, job);
  while (wispsCache.size > MAX_CACHED_WISPS) {
    const [oldest, url] = wispsCache.entries().next().value as [string, Promise<string>];
    wispsCache.delete(oldest);
    void url.then((u) => u.startsWith('blob:') && URL.revokeObjectURL(u));
  }
  return job;
}

interface MaskImage {
  url: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

/**
 * Masque de la brume en image, calculé une fois par carte : blanc = brume, noir = dégagé, bords
 * adoucis. Avant, le masque (traits floutés) était recalculé par le navigateur à chaque image.
 */
function maskImage(shapes: FogShapes, width: number, height: number, radius: number): MaskImage | null {
  if (typeof document === 'undefined') return null;
  const margin = radius * 2;
  const x = -margin, y = -margin, w = width + 2 * margin, h = height + 2 * margin;
  const scale = Math.min(1, MASK_MAX_PX / w);
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(w * scale));
  canvas.height = Math.max(1, Math.round(h * scale));
  const ctx = canvas.getContext('2d');
  if (!ctx) return null;
  ctx.fillStyle = '#fff';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.scale(scale, scale);
  ctx.translate(-x, -y);
  for (const c of shapes.circles) {
    const g = ctx.createRadialGradient(c.x, c.y, 0, c.x, c.y, c.r);
    g.addColorStop(0, 'rgba(0,0,0,1)');
    g.addColorStop(0.55, 'rgba(0,0,0,0.9)');
    g.addColorStop(1, 'rgba(0,0,0,0)');
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(c.x, c.y, c.r, 0, Math.PI * 2);
    ctx.fill();
  }
  // Couloirs : un trait flouté (bord doux) ; sans `ctx.filter` (certains navigateurs mobiles),
  // plusieurs traits de plus en plus étroits et serrés l'imitent.
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  const blur = typeof ctx.filter === 'string';
  const steps: readonly (readonly [number, number])[] = blur
    ? [[1, 0.9]]
    : [[1.5, 0.12], [1.4, 0.12], [1.3, 0.14], [1.2, 0.16], [1.1, 0.2], [1, 0.28], [0.9, 0.4], [0.75, 0.75]];
  for (const c of shapes.corridors) {
    if (blur) ctx.filter = `blur(${Math.max(1, c.width * 0.3 * scale)}px)`;
    for (const [k, alpha] of steps) {
      ctx.strokeStyle = `rgba(0,0,0,${alpha})`;
      ctx.lineWidth = c.width * k;
      ctx.beginPath();
      c.points.forEach((p, i) => (i ? ctx.lineTo(p.x, p.y) : ctx.moveTo(p.x, p.y)));
      ctx.stroke();
    }
  }
  // Poches entre lieux proches : triangles pleins, bord adouci par le même flou.
  if (blur) ctx.filter = `blur(${Math.max(1, radius * 0.25 * scale)}px)`;
  ctx.fillStyle = 'rgba(0,0,0,0.9)';
  for (const t of shapes.pockets) {
    ctx.beginPath();
    t.forEach((p, i) => (i ? ctx.lineTo(p.x, p.y) : ctx.moveTo(p.x, p.y)));
    ctx.fill();
  }
  if (blur) ctx.filter = 'none';
  return { url: canvas.toDataURL('image/png'), x, y, w, h };
}

/**
 * Brume de la carte 2D (Q4) : opaque, aux couleurs du style, dégagée aux lieux découverts, aux
 * destinations entrevues et le long des routes.
 *
 * Volutes : le bruit fractal d'origine (même fréquence, mêmes couleurs), calculé une seule fois en
 * image ; deux tirages glissent lentement en sens opposés (le second, plus fin et plus léger,
 * remplace la « respiration » de l'ancienne version). Le navigateur ne fait que déplacer ces
 * images (animations CSS) : fluide, sans scintillement. Le masque est lui aussi une image.
 */
export function Fog2D({ map, view, unit }: {
  map: MapView;
  /** Partie de la carte affichée (unités de carte). */
  view: { x: number; y: number; w: number; h: number };
  /** Unités de carte par pixel d'écran (zoom). */
  unit: number;
}) {
  const shapes = useMemo(() => fogShapes(map), [map]);
  // Couleur de la brume : celle du style de carte (style « default » : gris-bleu historique).
  const theme = useMapTheme();
  const fogColor = theme.id === 'default' ? '#8f98a4' : theme.fog.fill;
  const radius = map.fog?.radius ?? 1;
  const active = !!shapes && !!map.fog;
  const mask = useMemo(() => (shapes && map.fog ? maskImage(shapes, map.width, map.height, radius) : null), [shapes, map.fog, map.width, map.height, radius]);
  const { width: w, height: h } = map;
  // Fréquence du bruit : quelques volutes par zone découverte (comme avant).
  const freq = Math.min(0.2, 1.2 / Math.max(1, radius));
  const m = w * WISPS_REACH;
  const drift = w * 0.065;
  // Volutes à la résolution de l'écran, pour la vue seulement (recalculées au zoom ou loin).
  const [shown, setShown] = useState<{ patch: Patch; urls: [string, string] } | null>(null);
  const [patch, setPatch] = useState<Patch | null>(null);
  const dpr = typeof window === 'undefined' ? 1 : Math.min(2, window.devicePixelRatio || 1);
  useEffect(() => {
    if (!active) return;
    // Attente courte : pendant un zoom à la molette, une seule image à la fin.
    const id = window.setTimeout(() => {
      setPatch((cur) => wantedPatch({ x: view.x, y: view.y, width: view.w, height: view.h }, unit, dpr, { x: -m, y: -h * WISPS_REACH, width: w + 2 * m, height: h * (1 + 2 * WISPS_REACH) }, drift, cur));
    }, 180);
    return () => window.clearTimeout(id);
  }, [active, view.x, view.y, view.w, view.h, unit, dpr, m, w, h, drift]);
  useEffect(() => {
    if (!active || !patch || typeof document === 'undefined') return;
    let alive = true;
    const second = Number((freq * 1.12).toFixed(5));
    void Promise.all([wispsImage(patch.region, freq, 7, patch.ppu), wispsImage(patch.region, second, 8, patch.ppu)]).then(
      (urls) => alive && setShown({ patch, urls }),
    );
    return () => {
      alive = false;
    };
  }, [active, patch, freq]);
  if (!shapes || !map.fog) return null;
  // Brume et masque : aussi loin que les volutes (au-delà, rien de la carte ne se voit).
  const big = { x: -w * WISPS_REACH, y: -h * WISPS_REACH, width: w * (1 + 2 * WISPS_REACH), height: h * (1 + 2 * WISPS_REACH) };
  const sway = (dx: number, dy: number, secs: number, opacity = 1): CSSProperties =>
    ({ '--fog-dx': `${dx}px`, '--fog-dy': `${dy}px`, animationDuration: `${secs}s`, opacity }) as CSSProperties;
  return (
    <g className="fog-2d" pointerEvents="none">
      <defs>
        <mask id="fog-mask" maskUnits="userSpaceOnUse" x={big.x} y={big.y} width={big.width} height={big.height}>
          <rect {...big} fill="#fff" />
          {mask && <image href={mask.url} x={mask.x} y={mask.y} width={mask.w} height={mask.h} preserveAspectRatio="none" />}
        </mask>
      </defs>
      <g mask="url(#fog-mask)">
        <rect {...big} fill={fogColor} />
        {shown && (
          <g className="fog-clouds">
            {/* Va-et-vient lent ; amplitude selon la vue (6 % × 4 % de la carte en vue d'ensemble). */}
            <g className="fog-sway" style={sway(shown.patch.drift * 0.92, shown.patch.drift * 0.62, 60)}>
              <image href={shown.urls[0]} {...shown.patch.region} preserveAspectRatio="none" />
            </g>
            <g className="fog-sway" style={sway(-shown.patch.drift * 0.77, shown.patch.drift * 0.54, 43, 0.45)}>
              <image href={shown.urls[1]} {...shown.patch.region} preserveAspectRatio="none" />
            </g>
          </g>
        )}
      </g>
    </g>
  );
}
