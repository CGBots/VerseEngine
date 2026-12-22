import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useWheelCapture } from '../map/useWheelCapture';
import { apiBlobUrl, type MapView } from '../api';
import { frameView, placesBox, roadPath, splitAlong, type MapPoint, type PlayerMotion } from '../map/geometry';
import { useAnimatedPosition, useTween } from '../map/useMotion';
import { lerp, SHUTTLE_COLORS, SHUTTLE_GLYPH, type RiderMark } from '../map/shuttleMark';
import type { ShuttleKind } from '../shuttle/api';
import { initials, pinPath } from '../map/player';
import { Fog2D } from './Fog2D';
import { iconBox, iconsIn, reliefIconsImage, reliefRasterScale, reliefZoomFactor, slotOf, symbolsMarkup, useReliefSet } from '../map/reliefIcons';
import { fitRect, fogFocus } from '../map/fog';
import { anchorPath, burgFont, burgRadius, declutterLabels, labelBelow, reliefRaster, reliefShade, riverOutline, seaCss, seaLayers, styleRaster, upscaleFactor, type Raster } from '../map/azgaarStyle';
import { vectorLayers } from '../map/azgaarVector';
import { paletteOf, readableLabel } from '../map/themePalette';
import { useMapTheme } from '../map/themeStore';
import { proceduralTerrain, type Heightmap } from '../map/procedural';

import { pinnedPlaces, placeHit, placeReach, type Company, type OtherGroup } from '../map/motion';

interface Props {
  map: MapView;
  currentPlaceId: string | null;
  reachable: Set<string>;
  motion: PlayerMotion | null;
  playerPicture: string | null;
  playerName: string;
  onSelectPlace: (id: string) => void;
  /** Mode admin : clic sur une route (sa fenêtre). Absent : les routes ne se cliquent pas. */
  onSelectRoad?: (id: string) => void;
  /** Vue à recentrer sur ce point (un nouvel objet à chaque demande). */
  recenter?: { at: MapPoint } | null;
  /** Autres groupes (mode spectateur). */
  others?: OtherGroup[];
  /** Joueur à bord d'une navette : son épingle prend la forme du médaillon de la navette. */
  ride?: RiderMark | null;
  /** D'autres personnes au même endroit : leur nombre sur l'épingle du joueur, liste au clic. */
  company?: Company | null;
}

interface Box { x: number; y: number; w: number; h: number }

const toAttr = (pts: MapPoint[]) => pts.map((p) => `${p.x},${p.y}`).join(' ');

/** Image Azgaar chargée avec le jeton de session, puis affichée via une URL `blob:` locale. */
function useBackground(url: string | null): string | null {
  const [blob, setBlob] = useState<string | null>(null);
  useEffect(() => {
    if (!url) return setBlob(null);
    let revoked = false;
    let current: string | null = null;
    apiBlobUrl(url).then((u) => {
      if (revoked) return URL.revokeObjectURL(u);
      current = u;
      setBlob(u);
    }).catch(() => setBlob(null));
    return () => {
      revoked = true;
      if (current) URL.revokeObjectURL(current);
    };
  }, [url]);
  return blob;
}

/**
 * Vue bornée à la carte : on ne dézoome pas au-delà de la carte entière (au-delà, rien à voir,
 * et la brume coûterait cher à calculer), et le centre de la vue reste sur la carte. `aspect` :
 * largeur / hauteur de la vue à l'écran (la partie visible est la boîte élargie à ces
 * proportions).
 */
export function limitView(b: Box, mapW: number, mapH: number, aspect: number, area: Box = { x: 0, y: 0, w: mapW, h: mapH }): Box {
  const a = aspect > 0 && Number.isFinite(aspect) ? aspect : area.w / area.h;
  // Partie visible la plus grande : la zone explorable entière, élargie aux proportions de l'écran.
  const maxVisible = Math.max(area.w, area.h * a);
  const visible = Math.max(b.w, b.h * a);
  let { x, y, w, h } = b;
  if (visible > maxVisible) {
    const k = maxVisible / visible;
    const cx = x + w / 2, cy = y + h / 2;
    w *= k;
    h *= k;
    x = cx - w / 2;
    y = cy - h / 2;
  }
  // Centre de la vue dans la zone ; vue entière : zone centrée.
  const full = Math.max(w, h * a) >= maxVisible - 1e-6;
  const cx = full ? area.x + area.w / 2 : Math.min(area.x + area.w, Math.max(area.x, x + w / 2));
  const cy = full ? area.y + area.h / 2 : Math.min(area.y + area.h, Math.max(area.y, y + h / 2));
  return { x: cx - w / 2, y: cy - h / 2, w, h };
}

/**
 * Zone où la vue peut aller : sous brouillard, la partie découverte ; sinon la zone importée
 * (lasso) ; sinon la carte entière. Une marge autour, dans la carte.
 */
export function explorableArea(map: Pick<MapView, 'width' | 'height' | 'zone'>, focus: Box | null): Box {
  let r: Box = { x: 0, y: 0, w: map.width, h: map.height };
  const poly = map.zone?.polygon ?? [];
  if (focus) r = focus;
  else if (poly.length >= 3) {
    const xs = poly.map((p) => p[0]), ys = poly.map((p) => p[1]);
    r = { x: Math.min(...xs), y: Math.min(...ys), w: Math.max(...xs) - Math.min(...xs), h: Math.max(...ys) - Math.min(...ys) };
  }
  const pad = 0.06 * Math.max(r.w, r.h);
  const x0 = Math.max(0, r.x - pad), y0 = Math.max(0, r.y - pad);
  const x1 = Math.min(map.width, r.x + r.w + pad), y1 = Math.min(map.height, r.y + r.h + pad);
  return x1 > x0 && y1 > y0 ? { x: x0, y: y0, w: x1 - x0, h: y1 - y0 } : { x: 0, y: 0, w: map.width, h: map.height };
}

/**
 * Zoom maximal : la vue montre au moins `1 / MAX_ZOOM` de la largeur de la carte. Plus fort au
 * doigt (écran tactile), pour bien voir et viser les lieux.
 */
const MAX_ZOOM = typeof matchMedia === 'function' && matchMedia('(pointer: coarse)').matches ? 80 : 50;
/** Zoom par pixel de molette : un cran de souris (≈ 100 px) zoome d'environ 8 %. */
const WHEEL_ZOOM = 0.0008;

/** Facteur de zoom d'un évènement de molette, proportionnel au défilement (pavé tactile : doux). */
export function wheelFactor(deltaY: number, deltaMode: number): number {
  const px = deltaMode === 1 ? deltaY * 16 : deltaMode === 2 ? deltaY * 400 : deltaY;
  return Math.exp(Math.max(-300, Math.min(300, px)) * WHEEL_ZOOM);
}

/** Attente avant de refaire l'image du relief après un changement de taille (zoom). */
const RELIEF_REDRAW_MS = 400;

/** Icônes de relief dessinées en vecteurs au plus (au-delà, l'image seule). */
const MAX_SHARP_ICONS = 1500;

/** Écart d'échelle au-delà duquel l'échelle figée est mise à jour même pendant un geste. */
const MAX_FROZEN_RATIO = 1.6;

/**
 * Échelle des traits et des textes, figée pendant un geste (glisser, molette, pincer) : seul le
 * cadrage change alors, ce que le navigateur fait sans recalculer la carte. Elle se met à jour
 * `ms` après la fin du geste, et tout de suite hors geste (cadrage, recentrage, taille d'écran).
 */
function useSettledUnit(live: number, gestureAt: React.RefObject<number>, ms: number): number {
  const [settled, setSettled] = useState(live);
  useLayoutEffect(() => {
    if (live === settled) return;
    const since = performance.now() - gestureAt.current;
    // Hors geste, ou zoom déjà important (textes et traits trop grossis ou trop fins, coûteux à
    // dessiner ou illisibles) : mise à jour tout de suite.
    const ratio = live / settled;
    if (since >= ms || ratio > MAX_FROZEN_RATIO || ratio < 1 / MAX_FROZEN_RATIO) return setSettled(live);
    const t = setTimeout(() => setSettled(live), ms - since);
    return () => clearTimeout(t);
  }, [live, settled, gestureAt, ms]);
  return settled;
}

/** Image `data:` d'un rendu (une case = un pixel, agrandie et lissée par le navigateur). */
function rasterUrl(raster: Raster | null): string | null {
  if (!raster || typeof document === 'undefined') return null;
  try {
    const canvas = document.createElement('canvas');
    canvas.width = raster.width;
    canvas.height = raster.height;
    const ctx = canvas.getContext('2d');
    if (!ctx) return null;
    ctx.putImageData(new ImageData(raster.data, raster.width, raster.height), 0, 0);
    // WebP : bien plus léger et rapide à produire qu'un PNG pour une image de cette taille
    // (le navigateur revient au PNG s'il ne sait pas l'écrire).
    return canvas.toDataURL('image/webp', 0.92);
  } catch {
    return null;
  }
}

/** Relief de repli (carte sans rendu Azgaar) : heightmap Azgaar, sinon terrain généré. */
function fallbackHeightmap(map: MapView): Heightmap {
  if (map.terrain && map.terrain.cols > 1 && map.terrain.rows > 1) return map.terrain;
  const cols = 240;
  return proceduralTerrain(map, cols, Math.max(2, Math.round((cols * map.height) / Math.max(1, map.width))));
}

/**
 * Carte 2D dans le repère de la carte. Avec l'image exportée par Azgaar (hors brouillard), elle
 * est affichée telle quelle. Sinon, rendu façon Azgaar d'après les données du serveur (biomes,
 * mers, rivières, États, icônes des bourgs), ou d'après le relief pour une carte sans données
 * Azgaar. Glisser = déplacer, molette ou pincer = zoom.
 */
/** Pictogramme d'une navette, centré en (0, 0). */
function ShuttleGlyph({ kind, size }: { kind: ShuttleKind; size: number }) {
  return (
    <g transform={`scale(${size / 24}) translate(-12 -12)`}>
      <path d={SHUTTLE_GLYPH[kind]} fill="none" stroke={SHUTTLE_COLORS.glyph} strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" />
    </g>
  );
}

/** Navette : petit médaillon posé sur la route, ou à côté du lieu quand elle est à quai. */
function ShuttleMark({ group, kind, unit }: { group: OtherGroup; kind: ShuttleKind; unit: number }) {
  const at = useAnimatedPosition(group.motion)?.at;
  const docked = useTween(group.motion.kind === 'place' ? 1 : 0);
  if (!at) return null;
  const r = 10 * unit;
  return (
    <g transform={`translate(${at.x + 19 * unit * docked} ${at.y - 4 * unit * docked})`} className={`shuttle-mark${group.onClick ? ' clickable' : ''}`}
      onClick={group.onClick ? () => group.onClick?.() : undefined} onPointerDown={group.onClick ? (e) => e.stopPropagation() : undefined}>
      <title>{group.name}</title>
      <circle r={14 * unit} fill="transparent" />
      {group.onClick && <circle className="shuttle-halo" r={r + 3 * unit} fill="none" stroke={SHUTTLE_COLORS.ring} strokeWidth={1.2 * unit} />}
      <circle r={r} fill={SHUTTLE_COLORS.disc} fillOpacity={0.94} stroke={SHUTTLE_COLORS.ring} strokeWidth={1.2 * unit} />
      <ShuttleGlyph kind={kind} size={12.5 * unit} />
      <text y={r + 11 * unit} fontSize={11 * unit} textAnchor="middle" className="map-label shuttle-name" style={{ strokeWidth: 2.5 * unit }}>
        {group.name}
      </text>
    </g>
  );
}

/** Zone de clic d'une épingle : sa tête seulement. La pointe et le point du lieu restent au lieu. */
function PinHit({ pinR, pinH }: { pinR: number; pinH: number }) {
  return <circle className="pin-hit" cx={0} cy={-pinH + pinR} r={pinR} />;
}

/** Petite bulle rouge en haut à droite d'une épingle : nombre de personnes à cet endroit. */
function CountBubble({ count, unit, pinR, pinH }: { count: number; unit: number; pinR: number; pinH: number }) {
  return (
    <g transform={`translate(${pinR * 0.78} ${-pinH + pinR * 0.22})`} className="pin-count">
      <circle r={8 * unit} fill="#ed4245" stroke="#141518" strokeWidth={1.2 * unit} />
      <text x={0} y={0} fontSize={9.5 * unit} textAnchor="middle" dominantBaseline="central" fill="#fff" fontWeight={700}>
        {count > 99 ? '99+' : count}
      </text>
    </g>
  );
}

/** Épingle d'un autre groupe (spectateur) : initiales et nom, animée comme celle du joueur. */
function OtherPin({ group, unit, pinR, pinH }: { group: OtherGroup; unit: number; pinR: number; pinH: number }) {
  const at = useAnimatedPosition(group.motion)?.at;
  if (!at) return null;
  return (
    <g
      transform={`translate(${at.x} ${at.y})`}
      className={`map-pin other${group.onClick ? ' clickable' : ''}`}
      onClick={group.onClick ? (e) => { e.stopPropagation(); group.onClick?.({ x: e.clientX, y: e.clientY }); } : undefined}
      onPointerDown={group.onClick ? (e) => e.stopPropagation() : undefined}
    >
      <path d={pinPath(pinR, pinH)} fill="#faa61a" stroke="#141518" strokeWidth={1.5 * unit} />
      <circle cx={0} cy={-pinH + pinR} r={pinR - 3 * unit} fill="#4e5058" />
      <text x={0} y={-pinH + pinR} fontSize={11 * unit} textAnchor="middle" dominantBaseline="central" fill="#fff" fontWeight={700}>
        {initials(group.name)}
      </text>
      {group.count && group.count > 1 ? (
        // Plusieurs personnes : une petite bulle avec leur nombre, comme sur l'épingle du joueur.
        <CountBubble count={group.count} unit={unit} pinR={pinR} pinH={pinH} />
      ) : (
        <text x={0} y={-pinH - 5 * unit} fontSize={12 * unit} textAnchor="middle" className="map-label" strokeWidth={3 * unit} paintOrder="stroke">
          {group.name}
        </text>
      )}
      {group.onClick && <PinHit pinR={pinR} pinH={pinH} />}
    </g>
  );
}

export function MapView2D({ map, currentPlaceId, reachable, motion, playerPicture, playerName, onSelectPlace, onSelectRoad, others, ride, recenter, company }: Props) {
  const animated = useAnimatedPosition(motion);
  const player = animated?.at ?? null;
  const background = useBackground(map.background?.url ?? null);
  const hasStates = !!map.style?.states && (map.style.state_colors?.some((c) => !!c) ?? false);
  // Couleurs des États toujours affichées (plus de bouton sur la carte ; le style se choisit dans
  // les Paramètres).
  const showStates = true;
  // Style de carte d'Azgaar choisi par le joueur (il habille aussi l'interface).
  const theme = useMapTheme();
  const styled = theme.id !== 'default';
  const palette = useMemo(() => paletteOf(theme), [theme]);
  const full: Box = { x: 0, y: 0, w: map.width, h: map.height };
  const [box, setBox] = useState<Box>(full);
  const [px, setPx] = useState(800); // largeur affichée, pour garder une taille de texte constante
  const ref = useRef<SVGSVGElement>(null);
  useWheelCapture(ref);
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const [imageFailed, setImageFailed] = useState(false);

  // Cadrage de départ (une fois par carte, quand la taille de la vue est connue) : les lieux et
  // une marge remplissent la vue (aucun nom ne touche le bord). Ensuite, c'est le joueur qui
  // déplace et zoome. Sous brouillard, la vue cadre la zone découverte (sur une grande carte, ce ne
  // serait qu'un point).
  const framed = useRef<string>('');
  const focus = fogFocus(map);
  const focusKey = focus ? `${focus.x},${focus.y},${focus.w},${focus.h}` : '';
  // Le dézoom s'arrête à la zone explorable (pas à la carte entière, souvent vide autour).
  // `focus` est recalculé à chaque rendu : `focusKey` le résume.
  const area = useMemo(() => explorableArea(map, focus), [map.width, map.height, map.zone, focusKey]);
  useEffect(() => {
    const el = ref.current;
    if (el && el.clientWidth && el.clientHeight) setBox((b) => limitView(b, map.width, map.height, el.clientWidth / el.clientHeight, area));
  }, [area]);
  useEffect(() => {
    const el = ref.current;
    const key = `${map.width}x${map.height}|${focusKey}`;
    if (!el || framed.current === key || !el.clientWidth || !el.clientHeight) return;
    // Le joueur a une position : on attend qu'elle soit calculée pour centrer dessus.
    if (motion && !player && !focus) return;
    framed.current = key;
    setBox(limitView(focus ? fitRect(focus, el.clientWidth, el.clientHeight) : frameView(placesBox(map), el.clientWidth, el.clientHeight, player), map.width, map.height, el.clientWidth / el.clientHeight, area));
    // `focus` est recalculé à chaque rendu : `focusKey` suffit ; les lieux ne recadrent pas la vue
    // à chaque rafraîchissement de la carte.
  }, [map.width, map.height, px, player, motion, focusKey]);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setPx(el.clientWidth || 800));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  /** Taille à l'écran : la largeur visible représente `px` pixels. */
  const liveUnit = Math.max(box.w / px, box.h / ((ref.current?.clientHeight || px * 0.6) || 1));
  // Instant du dernier geste : pendant un geste, l'échelle des traits et des textes est figée.
  const gestureAt = useRef(-Infinity);
  const unit = useSettledUnit(liveUnit, gestureAt, 150);

  const toMap = (clientX: number, clientY: number) => {
    const r = ref.current!.getBoundingClientRect();
    const scale = Math.max(box.w / r.width, box.h / r.height);
    const offX = (r.width * scale - box.w) / 2;
    const offY = (r.height * scale - box.h) / 2;
    return { x: box.x - offX + (clientX - r.left) * scale, y: box.y - offY + (clientY - r.top) * scale };
  };
  /** Proportions de la vue à l'écran (largeur / hauteur). */
  const viewAspect = () => {
    const el = ref.current;
    return el && el.clientWidth && el.clientHeight ? el.clientWidth / el.clientHeight : map.width / map.height;
  };
  const zoomAt = (cx: number, cy: number, factor: number) => {
    setBox((b) => {
      const w = Math.max(map.width / MAX_ZOOM, b.w * factor);
      const h = (w / b.w) * b.h;
      return limitView({ x: cx - ((cx - b.x) * w) / b.w, y: cy - ((cy - b.y) * h) / b.h, w, h }, map.width, map.height, viewAspect(), area);
    });
  };

  // Recentrage demandé : le point au milieu, en se rapprochant si la vue est trop large pour s'y
  // déplacer (un quart de la carte au plus).
  useEffect(() => {
    if (!recenter) return;
    const { x, y } = recenter.at;
    const a = viewAspect();
    setBox((b) => {
      const visible = Math.max(b.w, b.h * a);
      const k = Math.min(1, Math.max(map.width, map.height * a) / 4 / visible);
      const w = b.w * k;
      const h = b.h * k;
      return limitView({ x: x - w / 2, y: y - h / 2, w, h }, map.width, map.height, a, area);
    });
  }, [recenter]);

  const onWheel = (e: React.WheelEvent) => {
    gestureAt.current = performance.now();
    const p = toMap(e.clientX, e.clientY);
    zoomAt(p.x, p.y, wheelFactor(e.deltaY, e.deltaMode));
  };
  const onPointerDown = (e: React.PointerEvent) => {
    (e.target as Element).setPointerCapture?.(e.pointerId);
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
  };
  const onPointerMove = (e: React.PointerEvent) => {
    const prev = pointers.current.get(e.pointerId);
    if (!prev) return;
    gestureAt.current = performance.now();
    const all = [...pointers.current.entries()];
    if (all.length === 2) {
      // Pincement : rapport des écarts entre les deux doigts.
      const other = all.find(([id]) => id !== e.pointerId)![1];
      const before = Math.hypot(prev.x - other.x, prev.y - other.y);
      const after = Math.hypot(e.clientX - other.x, e.clientY - other.y);
      if (before > 0 && after > 0) {
        const mid = toMap((e.clientX + other.x) / 2, (e.clientY + other.y) / 2);
        zoomAt(mid.x, mid.y, before / after);
      }
    } else {
      const r = ref.current!.getBoundingClientRect();
      const scale = Math.max(box.w / r.width, box.h / r.height);
      setBox((b) => limitView({ ...b, x: b.x - (e.clientX - prev.x) * scale, y: b.y - (e.clientY - prev.y) * scale }, map.width, map.height, viewAspect(), area));
    }
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
  };
  const onPointerUp = (e: React.PointerEvent) => pointers.current.delete(e.pointerId);

  // À bord d'une navette, la pointe de l'épingle se rétracte : elle devient un médaillon comme la navette.
  const aboard = useTween(ride ? 1 : 0);
  const docked = useTween(motion?.kind === 'place' ? 1 : 0);
  const lastKind = useRef<ShuttleKind>('land');
  if (ride) lastKind.current = ride.kind;
  const pinR = lerp(17, 14, aboard) * unit;
  const pinH = lerp(50, 28, aboard) * unit;
  // Sur la route, le médaillon est centré sur le tracé ; à quai, il flotte au-dessus du lieu.
  const pinDy = aboard * lerp(pinR, -9 * unit, docked);
  const showImage = background && !imageFailed;
  // Rendu façon Azgaar (ou relief de repli), seulement sans l'image d'Azgaar.
  // Recalculé seulement si ce qui est dessiné change (pas à chaque rafraîchissement de la carte).
  const political = hasStates && showStates;
  const rasterKey = map.background
    ? ''
    : map.style
      ? `${map.style.surface}|${map.style.states ?? ''}|${map.terrain?.heights.length ?? 0}|${political}|${theme.id}|${!!map.style.vector?.hidden}`
      : `${JSON.stringify(map.terrain?.heights ?? map.places.map((p) => [p.id, p.x, p.y]))}|${map.width}x${map.height}|${theme.id}`;
  const terrainUrl = useMemo(() => {
    if (map.background) return null;
    if (map.style) return rasterUrl(styleRaster(map.style, map.terrain, { states: political, palette, landAsSea: !!map.style.vector, flatSea: !!map.style.vector, hiddenAsSea: !!map.style.vector?.hidden },
      // Carte vectorielle : l'image ne porte plus que la mer unie et le brouillard, pas besoin de finesse.
      map.style.vector ? 2 : upscaleFactor(map.style.cols)));
    const hm = fallbackHeightmap(map);
    return rasterUrl(reliefRaster(hm, { palette, soft: hm !== map.terrain }, upscaleFactor(hm.cols)));
    // `rasterKey` résume tout ce qui est lu ici.
  }, [rasterKey]);
  // Noms sans chevauchement à l'échelle courante (recalculés par paliers de zoom).
  const zoomStep = Math.round(Math.log2(unit) * 6);
  const reach = useMemo(() => placeReach(map.places), [map.places]);
  // Épingles posées sur un lieu : son nom passe dessous, lisible et cliquable.
  const pinnedKey = [...pinnedPlaces(map.places, motion, others)].join(' ');
  const pinned = useMemo(() => new Set(pinnedKey ? pinnedKey.split(' ') : []), [pinnedKey]);
  const labelled = useMemo(
    () =>
      declutterLabels(
        map.places.map((p) => ({
          id: p.id, x: p.x, y: p.y, name: p.name,
          radius: burgRadius(p.burg) * unit, font: burgFont(p.burg) * unit, below: pinned.has(p.id),
          priority: (p.id === currentPlaceId ? 1000 : reachable.has(p.id) ? 500 : 0) + (p.burg?.capital ? 100 : 0) + (p.burg?.size ?? 1) * 10,
        })),
      ),
    // `unit` varie avec `zoomStep`.
    [map.places, zoomStep, currentPlaceId, reachable, pinned],
  );
  const rivers = useMemo(() => (map.style?.rivers ?? []).map((rv) => riverOutline(rv.points, rv.width)).filter(Boolean), [map.style]);
  const sea = seaCss(palette);
  const vectorId = useId();
  const vector = useMemo(() => (map.style?.vector && !map.background ? vectorLayers(map.style, { states: political, theme }) : null), [map.style, political, theme]);
  // Carte vectorielle : mer en bandes lisses et ombrage du relief sur les terres.
  const seaBands = useMemo(() => (vector && map.style ? seaLayers(map.style, map.width, map.height, palette) : []), [vector, map.style, map.width, map.height, palette]);
  // Habillage du style : rivières, routes, noms et icônes des bourgs, ombrage du relief.
  const riverColor = styled ? theme.rivers.fill : '#5d97bb';
  const riverOpacity = styled ? theme.rivers.opacity : 1;
  const reliefOpacity = styled ? 0.75 * Math.min(1, Math.max(0, theme.relief.opacity)) : 0.75;
  const routeStroke = styled ? theme.routes.stroke : '#8d502a';
  const routeDash = styled && theme.routes.dash ? theme.routes.dash.split(/[ ,]+/).map((n) => Number(n) * 1.5 * unit).join(' ') : undefined;
  const burgFill = styled ? theme.burgs.fill : '#f2f3f5';
  const burgStroke = styled ? theme.burgs.stroke : '#3e3e4b';
  const labelStyle = useMemo(() => {
    const label = styled ? readableLabel(theme.labels) : null;
    return label ? { fill: label.fill, stroke: label.halo, strokeOpacity: label.haloOpacity, fontFamily: theme.labels.font } : undefined;
  }, [styled, theme]);
  // Tracé des routes, calculé une fois par carte (et non à chaque image).
  const roadPoints = useMemo(() => new Map(map.roads.map((r) => {
    const pts = roadPath(map, r.from, r.to);
    return [r.id, pts.length < 2 ? null : toAttr(pts)] as const;
  })), [map]);
  const select = useRef(onSelectPlace);
  select.current = onSelectPlace;
  const dashOf = (dash: string) => (dash ? dash.split(/[ ,]+/).map((n) => Number(n) * 2 * unit).join(' ') : undefined);
  const shadeUrl = useMemo(() => {
    if (!vector || !map.terrain || map.terrain.cols < 2) return null;
    const w = Math.min(1800, map.terrain.cols * 4);
    return rasterUrl(reliefShade(map.terrain, w, (w * map.height) / map.width));
  }, [vector, map.terrain, map.width, map.height]);
  // Sous brouillard, les routes envoyées (empruntées, ou vers une destination) sont dessinées
  // par-dessus la brume : le serveur n'envoie que celles-là.
  const aboveFog = (road: MapView['roads'][number]) => !!map.fog && !!road;
  const drawRoad = (road: MapView['roads'][number]) => {
    // Avec Azgaar, les routes sont déjà dessinées sur la carte : seule la route secrète connue est marquée.
    if (showImage && !road.secret) return null;
    const pts = roadPoints.get(road.id);
    if (!pts) return null;
    // Sinon, routes brunes d'Azgaar sur un liseré clair (lisibles sur la brume comme sur la mer).
    return (
      <g key={road.id}>
        {!road.secret && (
          <polyline points={pts} fill="none" stroke={styled ? theme.labels.halo : '#f3ead2'} strokeOpacity={0.75} strokeWidth={4 * unit} strokeLinecap="round" strokeLinejoin="round" />
        )}
        <polyline points={pts} fill="none"
          stroke={road.secret ? '#d4a72c' : routeStroke} strokeWidth={(road.secret ? 3 : 1.8) * unit} strokeDasharray={road.secret ? `${6 * unit} ${4 * unit}` : routeDash}
          strokeLinecap="round" strokeLinejoin="round" />
      </g>
    );
  };
  const hiddenPath = vector ? map.style?.vector?.hidden : undefined;
  const hiddenFill = map.fog ? (theme.id === 'default' ? '#8f98a4' : theme.fog.fill) : `rgb(${(palette.hidden ?? [143, 152, 164]).join(',')})`;
  // Couches lourdes mémorisées : elles ne changent pas quand la vue bouge (seul le cadrage du SVG
  // change), seulement avec la carte, le style ou l'échelle figée des traits et des textes.
  const terrainLayer = useMemo(() => (map.background ? null : (
        <g className="map-terrain" pointerEvents="none">
          {/* Le large autour de la carte : les marges du cadrage ne sont pas un vide. */}
          <rect x={-map.width} y={-map.height} width={map.width * 3} height={map.height * 3} fill={sea} />
          {theme.texture && (
            <defs>
              {/* Texture du style (papier, plâtre…), répétée à taille fixe sur la carte. */}
              <pattern id={`${vectorId}-texture`} patternUnits="userSpaceOnUse" x={0} y={0} width={map.width} height={map.height}>
                {/* Une seule image sur toute la carte : pas de raccord visible au milieu. */}
                <image href={`/${theme.texture.href}`} x={0} y={0} width={map.width} height={map.height} preserveAspectRatio="xMidYMid slice" />
              </pattern>
            </defs>
          )}
          {terrainUrl && <image href={terrainUrl} x={0} y={0} width={map.width} height={map.height} preserveAspectRatio="none" />}
          {seaBands.map((b, i) => <path key={`sea${i}`} d={b.d} fill={b.fill} fillRule="evenodd" pointerEvents="none" />)}
          {theme.texture && (theme.texture.over !== 'land' || !vector) && (
            // Jusque dans les marges, comme la mer : sinon le bord de la carte se verrait.
            <rect x={-map.width} y={-map.height} width={map.width * 3} height={map.height * 3} fill={`url(#${vectorId}-texture)`} opacity={theme.texture.opacity} />
          )}
          {vector && (
            <g pointerEvents="none">
              {vector.land && <clipPath id={`${vectorId}-land`}><path d={vector.land} /></clipPath>}
              <g clipPath={vector.land ? `url(#${vectorId}-land)` : undefined}>
                <rect x={0} y={0} width={map.width} height={map.height} fill={vector.landFill} />
                {vector.biomeBlur > 0 && (
                  <filter id={`${vectorId}-blur`} x="-5%" y="-5%" width="110%" height="110%">
                    <feGaussianBlur stdDeviation={vector.biomeBlur} />
                  </filter>
                )}
                <g filter={vector.biomeBlur > 0 ? `url(#${vectorId}-blur)` : undefined}>
                  {vector.biomes.map((b, i) => <path key={i} d={b.d} fill={b.fill} stroke={b.fill} strokeWidth={0.6 * unit} strokeLinejoin="round" />)}
                </g>
                {vector.states.map((s, i) => <path key={i} d={s.d} fill={s.fill} fillOpacity={s.opacity} />)}
                {shadeUrl && reliefOpacity > 0 && <image href={shadeUrl} x={0} y={0} width={map.width} height={map.height} preserveAspectRatio="none" opacity={reliefOpacity} />}
                {theme.texture && theme.texture.over !== 'water' && (
                  <rect x={0} y={0} width={map.width} height={map.height} fill={`url(#${vectorId}-texture)`} opacity={theme.texture.opacity} />
                )}
              </g>
              {vector.lakes && <path d={vector.lakes.d} fill={vector.lakes.fill} fillOpacity={vector.lakes.opacity} stroke={vector.lakes.stroke} strokeWidth={0.8 * unit} strokeLinejoin="round" />}
              {vector.coast && <path d={vector.coast.d} fill="none" stroke={vector.coast.stroke} strokeOpacity={vector.coast.opacity} strokeWidth={vector.coast.width * unit} strokeLinejoin="round" strokeLinecap="round" />}
              {vector.borders && (
                <path d={vector.borders.d} fill="none" stroke={vector.borders.stroke} strokeOpacity={vector.borders.opacity} strokeWidth={vector.borders.width * unit}
                  strokeDasharray={dashOf(vector.borders.dash)} strokeLinejoin="round" strokeLinecap={vector.borders.linecap} />
              )}
            </g>
          )}
          {rivers.length > 0 && (
            <g fill={riverColor} stroke={riverColor} opacity={riverOpacity} strokeWidth={0.8 * unit} strokeLinejoin="round">
              {rivers.map((d, i) => <path key={i} d={d} />)}
            </g>
          )}
          {/* Partie cachée, bords lissés : teinte de la brume sous brouillard (les deux se fondent),
              sinon celle du dehors de la zone. */}
          {hiddenPath && <path d={hiddenPath} fill={hiddenFill} stroke={hiddenFill} strokeWidth={2 * unit} strokeLinejoin="round" />}
        </g>
  )), [map.background, map.width, map.height, sea, theme, vectorId, terrainUrl, seaBands, vector, shadeUrl, reliefOpacity, rivers, riverColor, riverOpacity, unit, hiddenPath, hiddenFill]);
  // Icônes de relief façon Azgaar (montagnes, collines, forêts…), au-dessus des rivières : une
  // image pour la vue d'ensemble ; de près, les icônes autour de la vue en vecteurs (nettes).
  const reliefCodes = vector && theme.relief.opacity > 0 ? map.style?.vector?.relief : undefined;
  const iconSet = useReliefSet(reliefCodes?.length ? theme.relief.set : null);
  // Taille des icônes selon le zoom : celle d'Azgaar sur la carte entière ; en se rapprochant,
  // elles grossissent bien moins que la carte (racine carrée du zoom), par paliers d'un quart d'octave.
  const wholeMapUnit = Math.max(map.width / px, map.height / ((ref.current?.clientHeight || px * 0.6) || 1));
  const reliefZoom = reliefZoomFactor(unit, wholeMapUnit);
  const reliefSize = (theme.relief.size > 0 ? theme.relief.size : 1) * reliefZoom;
  const [reliefUrl, setReliefUrl] = useState<string | null>(null);
  useEffect(() => {
    if (!reliefCodes?.length || !iconSet) {
      setReliefUrl(null);
      return;
    }
    let alive = true;
    // L'image précédente reste affichée jusqu'à la nouvelle (pas de clignotement au zoom), et
    // elle n'est refaite qu'une fois le zoom posé (pas à chaque palier pendant la molette).
    const timer = window.setTimeout(() => {
      reliefIconsImage(reliefCodes, iconSet, { set: theme.relief.set, size: reliefSize, stroke: theme.relief.stroke }, map.width, map.height).then((u) => {
        if (alive) setReliefUrl(u);
        else if (u) URL.revokeObjectURL(u);
      });
    }, RELIEF_REDRAW_MS);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [reliefCodes, iconSet, theme.relief.set, theme.relief.stroke, reliefSize, map.width, map.height]);
  useEffect(() => () => {
    if (reliefUrl) URL.revokeObjectURL(reliefUrl);
  }, [reliefUrl]);
  // Zone des icônes en vecteurs : la vue et une marge, recalculée par pas d'un huitième de vue
  // (pas à chaque image d'un déplacement), seulement quand l'image deviendrait floue.
  const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
  const sharpZone = (() => {
    if (!reliefCodes?.length || reliefRasterScale(map.width, map.height) * unit >= dpr * 0.75) return null;
    const w = unit * px;
    const h = w * (box.h / box.w);
    const step = w / 8;
    const cx = Math.round((box.x + box.w / 2) / step) * step;
    const cy = Math.round((box.y + box.h / 2) / step) * step;
    return { x: cx - w * 0.75, y: cy - h * 0.75, w: w * 1.5, h: h * 1.5 };
  })();
  const zoneKey = sharpZone ? `${sharpZone.x},${sharpZone.y},${sharpZone.w},${sharpZone.h}` : '';
  const reliefLayer = useMemo(() => {
    if (!reliefCodes?.length || !iconSet) return null;
    const prefix = `${vectorId}-relief`;
    const zone = zoneKey ? zoneKey.split(',').map(Number) : null;
    const near = zone ? iconsIn(reliefCodes, reliefSize, { x: zone[0], y: zone[1], w: zone[2], h: zone[3] }) : [];
    // Trop d'icônes à l'écran : l'image suffit (et reste fluide).
    const sharp = zone && near.length <= MAX_SHARP_ICONS ? near : null;
    const big = `M${-map.width} ${-map.height}h${map.width * 3}v${map.height * 3}h${-map.width * 3}Z`;
    return (
      <g className="map-relief" pointerEvents="none" opacity={Math.min(1, theme.relief.opacity)}>
        {sharp && zone && (
          <clipPath id={`${prefix}-out`}>
            <path clipRule="evenodd" d={`${big}M${zone[0]} ${zone[1]}h${zone[2]}v${zone[3]}h${-zone[2]}Z`} />
          </clipPath>
        )}
        {reliefUrl && <image href={reliefUrl} x={0} y={0} width={map.width} height={map.height} preserveAspectRatio="none" clipPath={sharp ? `url(#${prefix}-out)` : undefined} />}
        {sharp && (
          <g stroke={theme.relief.stroke}>
            <defs dangerouslySetInnerHTML={{ __html: symbolsMarkup(iconSet, prefix) }} />
            {sharp.map((i) => {
              const { x, y, d } = iconBox(reliefCodes, i, reliefSize);
              return <use key={i} href={`#${prefix}-${iconSet.slots[slotOf(reliefCodes[i]) ?? '']}`} x={x} y={y} width={d} height={d} />;
            })}
          </g>
        )}
      </g>
    );
  }, [reliefCodes, iconSet, reliefUrl, reliefSize, zoneKey, theme.relief.opacity, theme.relief.stroke, vectorId, map.width, map.height]);
  const roadsBelow = useMemo(() => map.roads.filter((road) => !aboveFog(road)).map(drawRoad),
    // `drawRoad` lit le style, l'échelle et les tracés.
    [map, roadPoints, showImage, styled, theme, routeStroke, routeDash, unit]);
  const roadsAbove = useMemo(() => map.roads.filter(aboveFog).map(drawRoad), [map, roadPoints, showImage, styled, theme, routeStroke, routeDash, unit]);
  // Mode admin : bande invisible le long de chaque route (dessinée ou non), qui se clique.
  const selectRoad = useRef(onSelectRoad);
  selectRoad.current = onSelectRoad;
  const clickableRoads = !!onSelectRoad;
  const roadHits = useMemo(() => (clickableRoads ? (
    <g className="map-road-hits">
      {map.roads.map((road) => {
        const pts = roadPoints.get(road.id);
        if (!pts) return null;
        return (
          <polyline key={road.id} className="map-road-hit" points={pts} fill="none" stroke="transparent" strokeWidth={10 * unit}
            strokeLinecap="round" strokeLinejoin="round" pointerEvents="stroke" onClick={() => selectRoad.current?.(road.id)}>
            <title>{road.name ?? ''}</title>
          </polyline>
        );
      })}
    </g>
  ) : null), [clickableRoads, map.roads, roadPoints, unit]);
  const placesLayer = useMemo(() => map.places.map((p) => {
        const fill = p.id === currentPlaceId ? '#57f287' : reachable.has(p.id) ? '#5865f2' : burgFill;
        // Icône du bourg façon Azgaar : cercle selon la population, carré pour une capitale, ancre des ports.
        const r = burgRadius(p.burg) * unit;
        const font = burgFont(p.burg) * unit;
        return (
          <g key={p.id} className="map-place" onClick={() => select.current(p.id)}>
            <circle className="place-hit" cx={p.x} cy={p.y} r={placeHit(reach.get(p.id) ?? Infinity, r, unit)} />
            {p.burg?.capital ? (
              <rect x={p.x - r * 0.85} y={p.y - r * 0.85} width={r * 1.7} height={r * 1.7} fill={fill} stroke={burgStroke} strokeWidth={2 * unit} />
            ) : (
              <circle cx={p.x} cy={p.y} r={r} fill={fill} stroke={burgStroke} strokeWidth={2 * unit} />
            )}
            {p.burg?.port && (
              <path d={anchorPath(4 * unit)} transform={`translate(${p.x + r + 5 * unit} ${p.y + r * 0.6})`} fill="none"
                stroke={burgStroke} strokeWidth={1.4 * unit} strokeLinecap="round" />
            )}
            {labelled.has(p.id) && (
              <text x={p.x} y={pinned.has(p.id) ? labelBelow(p.y, r, font) : p.y - r - 5 * unit} fontSize={font} textAnchor="middle"
                className={`map-label azgaar${p.burg?.capital ? ' capital' : ''}`} style={labelStyle} strokeWidth={3.2 * unit} paintOrder="stroke">
                {p.name}
              </text>
            )}
          </g>
        );
      }), [map.places, currentPlaceId, reachable, burgFill, burgStroke, unit, labelled, labelStyle, pinned, reach]);
  return (
    <>
    <svg
      ref={ref}
      className={`map-2d${showImage ? ' with-background' : ''}`}
      style={!showImage && theme.filter === 'grayscale' ? { filter: 'grayscale(1)' } : undefined}
      viewBox={`${box.x} ${box.y} ${box.w} ${box.h}`}
      onWheel={onWheel}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
      role="img"
    >
      <defs>
        <clipPath id="pin-photo">
          <circle cx={0} cy={-pinH + pinR} r={pinR - 3 * unit} />
        </clipPath>
      </defs>
      {showImage && (
        <image href={background} x={0} y={0} width={map.width} height={map.height} preserveAspectRatio="none" onError={() => setImageFailed(true)} />
      )}
      {terrainLayer}
      {reliefLayer}
      {!showImage && styled && theme.vignette && theme.vignette.opacity > 0 && (
        <g pointerEvents="none">
          <defs>
            <radialGradient id={`${vectorId}-vignette`}>
              <stop offset="0.6" stopColor={theme.vignette.fill} stopOpacity={0} />
              <stop offset="1" stopColor={theme.vignette.fill} stopOpacity={1} />
            </radialGradient>
          </defs>
          <rect x={0} y={0} width={map.width} height={map.height} fill={`url(#${vectorId}-vignette)`} opacity={theme.vignette.opacity} />
        </g>
      )}
      {roadsBelow}
      {motion?.kind === 'road' && animated?.progress != null && (() => {
        // Trajet le long du tracé de la route : parcouru en plein, restant en pointillés.
        const { traveled, remaining } = splitAlong(motion.path, animated.progress);
        return (
          <g className="map-progress">
            <polyline points={toAttr(remaining)} fill="none" stroke="#f2f3f5" strokeWidth={3 * unit} strokeDasharray={`${2 * unit} ${6 * unit}`} strokeLinecap="round" strokeLinejoin="round" />
            <polyline points={toAttr(traveled)} fill="none" stroke="#141518" strokeWidth={7 * unit} strokeLinecap="round" strokeLinejoin="round" />
            <polyline points={toAttr(traveled)} fill="none" style={{ stroke: 'var(--travel-done)' }} strokeWidth={4.5 * unit} strokeLinecap="round" strokeLinejoin="round" />
          </g>
        );
      })()}
      {/* Brouillard (E8) : sous les routes et les lieux envoyés, qui restent lisibles. */}
      <Fog2D map={map} view={box} unit={unit} />
      {roadsAbove}
      {roadHits}
      {placesLayer}
      {others?.map((o) => (o.shuttle ? <ShuttleMark key={o.key} group={o} kind={o.shuttle} unit={unit} /> : <OtherPin key={o.key} group={o} unit={unit} pinR={12.75 * unit} pinH={37.5 * unit} />))}
      {player && (
        <g transform={`translate(${player.x} ${player.y + pinDy})`} className={`map-pin${ride?.onClick || company ? ' clickable' : ''}`}
          onClick={ride?.onClick ? () => ride.onClick?.() : company ? (e) => { e.stopPropagation(); company.onClick({ x: e.clientX, y: e.clientY }); } : undefined}
          onPointerDown={ride?.onClick || company ? (e) => e.stopPropagation() : undefined}>
          <path d={pinPath(pinR, pinH)} style={{ fill: 'var(--pin-player)' }} stroke="#141518" strokeWidth={1.5 * unit} />
          {aboard > 0 && <path d={pinPath(pinR, pinH)} fill={SHUTTLE_COLORS.disc} stroke={SHUTTLE_COLORS.ring} strokeWidth={1.4 * unit} opacity={aboard} />}
          {playerPicture ? (
            <image href={playerPicture} x={-pinR} y={-pinH} width={pinR * 2} height={pinR * 2} clipPath="url(#pin-photo)" preserveAspectRatio="xMidYMid slice" />
          ) : (
            <>
              <circle cx={0} cy={-pinH + pinR} r={pinR - 3 * unit} style={{ fill: 'var(--pin-core)' }} />
              <text x={0} y={-pinH + pinR} fontSize={lerp(14, 11.5, aboard) * unit} textAnchor="middle" dominantBaseline="central" style={{ fill: 'var(--pin-core-text)' }} fontWeight={700}>
                {initials(playerName)}
              </text>
            </>
          )}
          {/* Nombre de personnes ici (le joueur compris). */}
          {company && <CountBubble count={company.count} unit={unit} pinR={pinR} pinH={pinH} />}
          {/* Le pictogramme de la navette, accolé au portrait. */}
          {aboard > 0 && (
            <g transform={`translate(${pinR * 0.8} ${-pinH + pinR * 1.8}) scale(${aboard})`}>
              <circle r={7.5 * unit} fill={SHUTTLE_COLORS.disc} stroke={SHUTTLE_COLORS.ring} strokeWidth={1.1 * unit} />
              <ShuttleGlyph kind={lastKind.current} size={9.5 * unit} />
            </g>
          )}
          {(ride?.onClick || company) && <PinHit pinR={pinR} pinH={pinH} />}
        </g>
      )}
    </svg>
    </>
  );
}
